//! The names of a flake's native checks, once listed, for the later steps of the same work: a job runs `native` and `list` as steps of their own, and each of them
//! evaluated the flake to learn the same names.
//!
//! The record lies in the checkout's git directory, so it is no part of the tree. It counts only for exactly what it was listed from: the tracked content of the
//! tree, the lock file, the Nix version, the system, the arguments of the evaluation and `NIX_CONFIG`. Anything that cannot be established (no git, content that
//! differs from the index, a flake git does not track) means no record, and the flake is evaluated as before. A record that is there and does not fit is said in one line.
use crate::{event, Runner};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::PathBuf, process::Command};

pub(crate) struct Record {
    file: PathBuf,
    key: Value,
    system: String,
    arguments: Vec<String>,
    said: bool,
}

fn output(runner: &Runner, program: &str, arguments: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(arguments)
        .current_dir(&runner.root)
        .env_clear()
        .envs(&runner.environment)
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().to_owned())
}

/// What an evaluation of the flake at `runner.root` would read now; `Err` says why that cannot be told.
fn key(runner: &Runner, system: &str, arguments: &[String]) -> Result<Value, &'static str> {
    let git = |arguments: &[&str]| output(runner, "git", arguments);
    git(&["ls-files", "--error-unmatch", "flake.nix"]).ok_or("git does not track the flake")?;
    git(&[
        "diff",
        "--no-ext-diff",
        "--quiet",
        "--ignore-submodules=none",
    ])
    .ok_or("the checkout has uncommitted changes")?;
    let tree = git(&["write-tree"]).ok_or("the tree cannot be written")?;
    let within = git(&["rev-parse", "--show-prefix"]).ok_or("the checkout cannot be read")?;
    let lock = match fs::read(runner.root.join("flake.lock")) {
        Ok(bytes) => Some(format!("{:x}", Sha256::digest(bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err("the lock file cannot be read"),
    };
    let nix = output(runner, "nix", &["--version"]).ok_or("the Nix version cannot be asked")?;
    let config = runner
        .environment
        .get(std::ffi::OsStr::new("NIX_CONFIG"))
        .map(|value| format!("{:x}", Sha256::digest(value.as_encoded_bytes())));
    Ok(json!({
        "tree": tree,
        "within": within,
        "lock file": lock,
        "Nix": nix,
        "system": system,
        "arguments": arguments,
        "NIX_CONFIG": config,
    }))
}

fn again(reason: &str) {
    event(json!({"event":"nix-inventory-evaluated-again", "reason":reason}));
}

impl Record {
    /// Where the record of this checkout and system lies; `None` outside a git checkout.
    pub(crate) fn of(runner: &Runner, system: &str, arguments: &[String]) -> Option<Self> {
        let directory = output(runner, "git", &["rev-parse", "--absolute-git-dir"])?;
        let file = PathBuf::from(directory).join(format!("ccid-nix-inventory-{system}.json"));
        let (key, said) = match key(runner, system, arguments) {
            Ok(key) => (key, false),
            Err(reason) => {
                if file.exists() {
                    again(reason);
                }
                (Value::Null, true)
            }
        };
        Some(Self {
            file,
            key,
            system: system.to_owned(),
            arguments: arguments.to_vec(),
            said,
        })
    }

    /// The names listed from exactly this, marked as taken from the record.
    pub(crate) fn read(&mut self) -> Option<(Vec<String>, bool)> {
        if self.key.is_null() {
            return None;
        }
        let text = match fs::read(&self.file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => return self.refuse("the record cannot be read"),
        };
        let Ok(record) = serde_json::from_slice::<Value>(&text) else {
            return self.refuse("the record cannot be read");
        };
        if let Some(part) = self.key.as_object().and_then(|key| {
            key.iter()
                .find(|(name, value)| record["key"][name.as_str()] != **value)
        }) {
            let reason = format!("the {} differs from the listed one", part.0);
            return self.refuse(&reason);
        }
        match serde_json::from_value::<Vec<String>>(record["checks"].clone()) {
            Ok(names) if !names.is_empty() => Some((names, true)),
            _ => self.refuse("the record lists no checks"),
        }
    }

    fn refuse(&mut self, reason: &str) -> Option<(Vec<String>, bool)> {
        if !std::mem::replace(&mut self.said, true) {
            again(reason);
        }
        None
    }

    /// Keeps `names` if the flake is still what it was before the evaluation. A record that cannot be written costs the next step an evaluation, nothing else.
    pub(crate) fn write(&self, runner: &Runner, names: &[String]) {
        if self.key.is_null()
            || key(runner, &self.system, &self.arguments).as_ref() != Ok(&self.key)
        {
            return;
        }
        let Some(directory) = self.file.parent() else {
            return;
        };
        let _ = tempfile::NamedTempFile::new_in(directory).and_then(|mut file| {
            file.write_all(
                json!({"key":self.key, "checks":names})
                    .to_string()
                    .as_bytes(),
            )?;
            file.persist(&self.file).map_err(|error| error.error)?;
            Ok(())
        });
    }
}
