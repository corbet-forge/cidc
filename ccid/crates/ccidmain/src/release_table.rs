//! Part of the `verify` job: a `.ci/release.toml` the channel's release tool cannot read turns the ordinary check red, not only the release.
//!
//! The table is read by cidr at release time alone, so one the selected cidr refuses landed green and blocked every release of its repository unseen.
//! `cidr release version` reads the whole table: no network, no build, no token. The cidr is the one the channel selects, taken from where the runner
//! already has it (its tool root, or the release shim's cache) and checked by digest; nothing is fetched, and a runner without it says so and passes.
use crate::{failure, render_previous, value, Environment, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

const TABLE: &str = ".ci/release.toml";

/// All cidr gets besides `PATH`, and nothing that holds a token: where it finds the platform catalog, which a program with a `supported` table
/// cannot be planned without (a catalog file, else the channel file, else the shim's copy of the channel below the cache or home directory).
const CATALOG: [&str; 5] = [
    "CIDR_RELEASE_PLATFORMS_FILE",
    "CIDR_CHANNEL_FILE",
    "CCID_CHANNEL_FILE",
    "XDG_CACHE_HOME",
    "HOME",
];

/// A release program cidr can name to read the table: the first binary or library one.
fn program(table: &str) -> Result<Option<String>> {
    let table: toml::Table = toml::from_str(table)
        .map_err(|error| failure(format!("{TABLE} does not parse: {error}")))?;
    Ok(table
        .get("program")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .find(|p| {
            matches!(
                p.get("kind").and_then(toml::Value::as_str),
                Some("binary" | "library")
            )
        })
        .and_then(|p| p.get("name")?.as_str().map(str::to_owned)))
}

/// The revision and the binary of the channel's `tools.cidr` for release jobs (class `linux`), as far as this runner holds it.
fn selected(environment: &Environment) -> Option<(String, Option<PathBuf>)> {
    let channel = render_previous::channel_document(environment)?;
    let tool = channel.get("tools")?.get("cidr")?;
    let entry = tool
        .get("classes")
        .and_then(|classes| classes.get("linux"))
        .or_else(|| tool.get("default"))?;
    let revision = entry.get("revision")?.as_str()?.to_owned();
    let sha256 = entry.get("sha256")?.as_str()?;
    let binary = render_previous::verified_tool(environment, "cidr", &revision, sha256);
    Some((revision, binary))
}

pub(crate) fn check(repo: &Path, environment: &Environment) -> Result<()> {
    let Ok(table) = std::fs::read_to_string(repo.join(TABLE)) else {
        return Ok(());
    };
    let Some(program) = program(&table)? else {
        return Ok(());
    };
    let (revision, binary) = match selected(environment) {
        Some((revision, Some(binary))) => (revision, binary),
        Some((revision, None)) => {
            eprintln!("ccid job-run: {TABLE} not checked: cidr {revision}, which the release channel selects, is not on this runner");
            return Ok(());
        }
        None => {
            eprintln!(
                "ccid job-run: {TABLE} not checked: no release channel copy that selects a cidr"
            );
            return Ok(());
        }
    };
    let mut command = Command::new(&binary);
    command
        .args(["release", "version", "--program", &program, "--repo"])
        .arg(repo)
        .env_clear();
    for key in ["PATH"].into_iter().chain(CATALOG) {
        if let Some(found) = value(environment, key) {
            command.env(key, found);
        }
    }
    let output = command
        .output()
        .map_err(|error| failure(format!("cannot run cidr {revision}: {error}")))?;
    if output.status.success() {
        return Ok(());
    }
    Err(failure(format!(
        "{TABLE}: cidr {revision}, which the release channel selects, cannot read the release of this repository, so no release would pass:\n{}",
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const TWO: &str = "schema = 1\n[[program]]\nname = \"site\"\nkind = \"worker\"\n[[program]]\nname = \"prog\"\nkind = \"binary\"\n";

    /// A repository with `table`, a channel copy selecting a fake cidr (a script which refuses a table holding `_`), and a tool root.
    fn world(table: &str, held: bool) -> (tempfile::TempDir, Environment) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ci")).unwrap();
        std::fs::write(dir.path().join(TABLE), table).unwrap();
        let revision = "1".repeat(40);
        let triple = "x86_64-unknown-linux-gnu";
        let tool = dir.path().join("tools/cidr").join(&revision).join(triple);
        std::fs::create_dir_all(&tool).unwrap();
        let script = "#!/bin/sh\n[ \"$1 $2 $3 $4\" = \"release version --program prog\" ] || exit 2\n[ -z \"$FORGE_TOKEN\" ] || exit 3\nfor v in \"$CIDR_RELEASE_PLATFORMS_FILE\" \"$CIDR_CHANNEL_FILE\" \"$CCID_CHANNEL_FILE\" \"$XDG_CACHE_HOME\" \"$HOME\"; do [ -n \"$v\" ] || exit 4; done\nif grep -q _ \"$6/.ci/release.toml\"; then echo 'refused: a product name' >&2; exit 1; fi\n";
        std::fs::write(tool.join("cidr"), script).unwrap();
        std::fs::set_permissions(tool.join("cidr"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let sha256 = crate::release::draft::sha256_file(&tool.join("cidr")).unwrap();
        let channel = format!(
            r#"{{"tools":{{"cidr":{{"default":{{"revision":"{revision}","sha256":"{sha256}"}}}}}}}}"#
        );
        std::fs::write(dir.path().join("channel.json"), channel).unwrap();
        let root = if held { "tools" } else { "empty" };
        let environment: Environment = [
            ("CCID_CHANNEL_FILE", dir.path().join("channel.json")),
            ("CCID_TOOL_ROOT", dir.path().join(root)),
            ("CCID_TOOL_TRIPLE", triple.into()),
            ("XDG_CACHE_HOME", dir.path().join("cache")),
            ("CIDR_CHANNEL_FILE", dir.path().join("channel.json")),
            (
                "CIDR_RELEASE_PLATFORMS_FILE",
                dir.path().join("catalog.json"),
            ),
            ("HOME", dir.path().into()),
            // Not handed on: the fake cidr refuses to run when it sees it.
            ("FORGE_TOKEN", "secret".into()),
            ("PATH", std::env::var_os("PATH").unwrap().into()),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value.into()))
        .collect();
        (dir, environment)
    }

    #[test]
    fn a_table_the_selected_cidr_refuses_fails_and_one_it_reads_passes() {
        let (dir, environment) = world(TWO, true);
        check(dir.path(), &environment).unwrap();
        let (dir, environment) = world(&TWO.replace("prog\"", "prog\"\nx_y = 1"), true);
        let error = check(dir.path(), &environment).unwrap_err().to_string();
        assert!(error.contains("refused: a product name"), "{error}");
        assert!(error.contains(&"1".repeat(40)), "{error}");
    }

    #[test]
    fn nothing_is_judged_without_a_table_a_program_or_the_tool() {
        let bad = format!("{TWO}x_y = 1\n");
        let (dir, environment) = world(&bad, false);
        check(dir.path(), &environment).unwrap();
        let (dir, environment) = world("[[program]]\nname = \"a_b\"\nkind = \"worker\"\n", true);
        check(dir.path(), &environment).unwrap();
        std::fs::remove_file(dir.path().join(TABLE)).unwrap();
        check(dir.path(), &environment).unwrap();
    }

    #[test]
    fn a_table_that_is_not_toml_fails_without_any_tool() {
        let (dir, environment) = world("[[program]", false);
        assert!(check(dir.path(), &environment).is_err());
    }
}
