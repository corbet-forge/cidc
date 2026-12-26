//! drvpaths: what the system and home configurations of one commit of a flake repository evaluate to, computed once per commit
//! and kept, so the BEFORE half of a proof "no other system changes" (main against a branch's tip) is evaluated once per main
//! commit and not once per branch.
//!
//! The record of a commit is `{"sha":..,"nix":..,"systems":{name: drvPath},"homes":{name: {..}}}`. It is kept in
//! `<cache>/<SHA>.json` (the evaluation's messages in `<SHA>.json.log`), written atomically (a temporary file renamed), and
//! believed only when its own `sha` is the commit and its `nix` is this machine's `nix --version`. Two callers of one commit
//! compute it once: the second waits on `<SHA>.lock` for the first one's record.

use serde::Deserialize;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The names of what is evaluated, and how a home configuration is read: the deployment's own facts, given by the caller.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    /// NixOS configurations (`nixosConfigurations.<name>`).
    #[serde(default)]
    pub nixos: Vec<String>,
    /// system-manager configurations (`systemConfigs.<name>`).
    #[serde(default)]
    pub managed: Vec<String>,
    /// home-manager configurations (`homeConfigurations."<name>"`).
    #[serde(default)]
    pub homes: Vec<String>,
    /// A Nix function applied to each home's `config` (`nix eval --apply`); required when `homes` is not empty.
    pub home_apply: Option<String>,
    /// How many systems a complete record holds; default: the NixOS and managed names together.
    pub expected_systems: Option<usize>,
}

impl Targets {
    pub fn parse(text: &str) -> Result<Targets, String> {
        let t: Targets = toml::from_str(text).map_err(|e| e.to_string())?;
        if !t.homes.is_empty() && t.home_apply.is_none() {
            return Err("`homes` is set but `home_apply` is not".to_string());
        }
        Ok(t)
    }

    pub fn expected(&self) -> usize {
        self.expected_systems
            .unwrap_or(self.nixos.len() + self.managed.len())
    }
}

/// Where the records live and which nix reads them.
pub struct Env {
    pub cache: PathBuf,
    /// The `nix` command (`DRVPATHS_NIX`, default `nix`).
    pub nix: String,
}

/// A JSON string as `jq` prints it: control characters and DEL as escapes, everything else as is.
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Env {
    /// nix, with `SHELL` unset: the evaluation is `--impure`, and a recipe that reads `SHELL` (nixpkgs' drbd writes it into its
    /// postPatch) would give each caller's shell its own derivation, none of them what a pure evaluation gives.
    fn nix_command(&self) -> Command {
        let mut cmd = Command::new(&self.nix);
        cmd.env_remove("SHELL");
        cmd
    }

    /// The first line of `nix --version`; none when nix prints nothing.
    pub fn nix_version(&self) -> Option<String> {
        let out = self
            .nix_command()
            .arg("--version")
            .stdin(Stdio::inherit())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        (!text.is_empty()).then(|| text.split('\n').next().unwrap_or("").to_string())
    }

    /// The kept record of `sha`, when it is believed: its own `sha` and this machine's nix version.
    pub fn kept(&self, sha: &str) -> Option<Vec<u8>> {
        let bytes = fs::read(self.cache.join(format!("{sha}.json"))).ok()?;
        // asked of nix before the record is read, as the shell this replaces did
        let nix = self.nix_version().unwrap_or_default();
        let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        (v.get("sha")?.as_str()? == sha && v.get("nix")?.as_str()? == nix).then_some(bytes)
    }
}

/// Create `<out>.XXXXXX` exclusively with mode 0600, as `mktemp` does.
fn mktemp(out: &Path) -> std::io::Result<(File, PathBuf)> {
    use std::time::{SystemTime, UNIX_EPOCH};
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
        ^ (u64::from(std::process::id()) << 32);
    loop {
        let mut suffix = String::new();
        for _ in 0..6 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            suffix.push(CHARS[(seed >> 33) as usize % CHARS.len()] as char);
        }
        let mut name = out.as_os_str().to_owned();
        name.push(format!(".{suffix}"));
        let path = PathBuf::from(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Run one `nix` call of the record: its stdout goes into the record, its stderr into the log, its exit status is ignored (an
/// incomplete record is found by the check afterwards, as the shell this replaces did).
fn nix_into(env: &Env, args: &[&str], record: &File, log: &File) {
    let child = env
        .nix_command()
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(record.try_clone().unwrap())
        .stderr(log.try_clone().unwrap())
        .status();
    if let Err(e) = child {
        let mut log = log;
        let _ = writeln!(log, "{}: {e}", env.nix);
    }
}

/// The record of `sha` of the repository at `repo` into `out`, `<out>.log` holding the messages of the evaluation. Nothing is kept
/// unless the record is complete. The caller holds the machine's heavy-evaluation lock.
pub fn compute(
    env: &Env,
    targets: &Targets,
    repo: &str,
    sha: &str,
    out: &Path,
) -> Result<(), String> {
    let reference = format!("git+file://{repo}?rev={sha}");
    let (record, tmp) = mktemp(out).map_err(|e| {
        format!(
            "drvpaths: cannot create a temporary file for {}: {e}",
            out.display()
        )
    })?;
    let log_path = PathBuf::from(format!("{}.log", out.display()));
    let log = File::create(&log_path)
        .map_err(|e| format!("drvpaths: cannot write {}: {e}", log_path.display()))?;
    {
        let mut w = &record;
        // no line from nix: nothing is printed, the record is then not valid JSON and is refused below
        let nix_json = env
            .nix_version()
            .map(|v| json_string(&v))
            .unwrap_or_default();
        let _ = write!(
            w,
            "{{\"sha\":{},\"nix\":{},\"systems\":{{",
            json_string(sha),
            nix_json
        );
        let mut sep = "";
        for m in &targets.nixos {
            let _ = write!(w, "{sep}\"{m}\":");
            sep = ",";
            let expr = format!(
                "let f = builtins.getFlake \"{reference}\"; lib = f.inputs.nixpkgs.lib; in (f.nixosConfigurations.\"{m}\".extendModules\n        {{ modules = [ {{ system.configurationRevision = lib.mkForce null; }} ]; }}).config.system.build.toplevel.drvPath"
            );
            nix_into(
                env,
                &["eval", "--impure", "--json", "--expr", &expr],
                &record,
                &log,
            );
        }
        for m in &targets.managed {
            let _ = write!(w, ",\"{m}\":");
            nix_into(
                env,
                &[
                    "eval",
                    "--json",
                    &format!("{reference}#systemConfigs.{m}.drvPath"),
                ],
                &record,
                &log,
            );
        }
        let _ = write!(w, "}},\"homes\":{{");
        sep = "";
        for m in &targets.homes {
            let _ = write!(w, "{sep}\"{m}\":");
            sep = ",";
            let apply = targets.home_apply.as_deref().unwrap_or_default();
            nix_into(
                env,
                &[
                    "eval",
                    "--json",
                    &format!("{reference}#homeConfigurations.\"{m}\".config"),
                    "--apply",
                    apply,
                ],
                &record,
                &log,
            );
        }
        let _ = writeln!(w, "}}}}");
    }
    drop(record);
    if !is_complete(&tmp, sha, targets.expected()) {
        let _ = fs::remove_file(&tmp);
        let mut msg = format!(
            "drvpaths: the evaluation of {sha} gave no complete record ({}):",
            log_path.display()
        );
        let tail = tail_lines(&fs::read(&log_path).unwrap_or_default(), 5);
        if !tail.is_empty() {
            msg.push('\n');
            msg.push_str(&String::from_utf8_lossy(&tail));
        }
        return Err(msg.trim_end_matches('\n').to_string());
    }
    fs::rename(&tmp, out).map_err(|e| format!("drvpaths: cannot keep {}: {e}", out.display()))
}

/// `jq -e '.sha == $sha and (.systems | length) == N'`.
fn is_complete(path: &Path, sha: &str, systems: usize) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if f.read_to_end(&mut bytes).is_err() {
        return false;
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let len = match v.get("systems") {
        Some(serde_json::Value::Object(o)) => o.len(),
        Some(serde_json::Value::Array(a)) => a.len(),
        Some(serde_json::Value::String(s)) => s.chars().count(),
        _ => 0,
    };
    v.get("sha").and_then(|s| s.as_str()) == Some(sha) && len == systems
}

/// The last `n` lines as `tail -n` prints them.
pub fn tail_lines(bytes: &[u8], n: usize) -> Vec<u8> {
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let lines: Vec<&[u8]> = body.split(|&b| b == b'\n').collect();
    let from = lines.len().saturating_sub(n);
    let mut out = lines[from..].join(&b'\n');
    if bytes.ends_with(b"\n") {
        out.push(b'\n');
    }
    out
}

/// The text form of a record: `<system> <drvPath>` per system, in the record's order.
pub fn systems_text(record: &[u8]) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_slice(record).map_err(|e| e.to_string())?;
    let serde_json::Value::Object(systems) = v.get("systems").unwrap_or(&serde_json::Value::Null)
    else {
        return Err("the record has no systems".to_string());
    };
    let mut out = String::new();
    for (k, v) in systems {
        match v {
            serde_json::Value::String(s) => out.push_str(&format!("{k} {s}\n")),
            other => out.push_str(&format!("{k} {other}\n")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_strings_are_printed_as_jq_prints_them() {
        assert_eq!(json_string("nix (Nix) 2.31.1"), "\"nix (Nix) 2.31.1\"");
        assert_eq!(
            json_string("a\"b\\c\td\u{1}e\u{7f}é"),
            "\"a\\\"b\\\\c\\td\\u0001e\\u007fé\""
        );
    }

    #[test]
    fn tail_keeps_the_last_lines() {
        assert_eq!(tail_lines(b"1\n2\n3\n4\n5\n6\n7\n", 5), b"3\n4\n5\n6\n7\n");
        assert_eq!(tail_lines(b"1\n2", 5), b"1\n2");
        assert_eq!(tail_lines(b"", 5), b"");
    }

    #[test]
    fn the_text_form_follows_the_records_order() {
        let rec = br#"{"sha":"x","systems":{"b":"/1","a":"/2"},"homes":{}}"#;
        assert_eq!(systems_text(rec).unwrap(), "b /1\na /2\n");
        assert!(systems_text(br#"{"sha":"x"}"#).is_err());
    }

    #[test]
    fn targets_default_the_expected_systems() {
        let t = Targets::parse("nixos = [\"a\", \"b\"]\nmanaged = [\"c\"]").unwrap();
        assert_eq!(t.expected(), 3);
        assert_eq!(
            Targets::parse("nixos = [\"a\"]\nexpected_systems = 8")
                .unwrap()
                .expected(),
            8
        );
        assert!(Targets::parse("homes = [\"h\"]").is_err());
    }
}
