//! `[[tools]]`: released programs a job needs, each one file named by version, address and sha256 (docs/job-runtime.md).
//! `job-run` fetches them, verifies the digest and puts them on the job's `PATH`. Nothing is built. A token is sent only for
//! a tool that names a `fetch_token`, and only to the job's own forge.

use crate::{failure, jobs, Result};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    /// The file name on `PATH`.
    pub name: String,
    pub version: String,
    /// An `https://` address of the program itself (not an archive).
    pub url: String,
    /// Lower-case hex sha256 of that file.
    pub sha256: String,
    /// A registry READ token to fetch with, named like an entry of a job's `fetch_tokens`: the Actions secret
    /// `CARGO_REGISTRIES_<NAME>_TOKEN`, handed to `job-run` as `CCID_FETCH_TOKEN_<NAME>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_token: Option<String>,
}

/// Refuse a list that could not be fetched as written.
pub(crate) fn validate(tools: &[Tool]) -> Result<()> {
    let plain = |text: &str| {
        !text.is_empty()
            && !text.starts_with(['.', '-'])
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
    };
    let mut names = BTreeSet::new();
    for tool in tools {
        let refuse = |why: &str| Err(failure(format!("[[tools]] {:?}: {why}", tool.name)));
        if !plain(&tool.name) {
            return refuse("name must be a plain file name");
        }
        if !names.insert(&tool.name) {
            return refuse("declared twice");
        }
        if !plain(&tool.version) {
            return refuse("version must be a plain word such as 1.2.3");
        }
        let host = tool.url.strip_prefix("https://").unwrap_or_default();
        let host = host.split('/').next().unwrap_or_default();
        if host.is_empty()
            || host.contains('@')
            || tool
                .url
                .contains(|c: char| c.is_whitespace() || c.is_control())
        {
            return refuse("url must be an https:// address without credentials");
        }
        if tool.sha256.len() != 64
            || !tool
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return refuse("sha256 must be 64 lower-case hex digits");
        }
        if let Some(name) = &tool.fetch_token {
            jobs::validate_fetch_token_name(name)?;
        }
    }
    Ok(())
}

/// Where fetched tools are kept between jobs: under the runner's tool root where a job may write there (a runner's own is
/// often read-only to its jobs), else the user's cache. Entries are named by their digest, so two jobs never want
/// different bytes under one name.
fn store() -> PathBuf {
    ccidb::download::tool_store(|name| std::env::var_os(name))
}

fn digest(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::io::BufReader::with_capacity(1 << 16, fs::File::open(path).ok()?);
    let mut hash = Sha256::new();
    loop {
        let read = std::io::BufRead::fill_buf(&mut file).ok()?;
        if read.is_empty() {
            break;
        }
        hash.update(read);
        let length = read.len();
        std::io::BufRead::consume(&mut file, length);
    }
    Some(
        hash.finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

/// What a job may fetch with: its forge and the variables the shim handed to `job-run`.
pub(crate) struct Access<'a> {
    pub server_url: &'a str,
    pub lookup: &'a dyn Fn(&str) -> Option<String>,
}

/// The curl configuration that sends `tool`'s token, `None` for a tool without one. Refused when the secret is missing, or
/// when the address is not on the job's own forge over https. Errors name the variable, never the value.
fn authorization(tool: &Tool, access: &Access<'_>) -> Result<Option<String>> {
    let Some(registry) = &tool.fetch_token else {
        return Ok(None);
    };
    let refuse = |why: String| failure(format!("tool {} {}: {why}", tool.name, tool.version));
    let variable = format!("CCID_FETCH_TOKEN_{}", jobs::fetch_token_suffix(registry));
    let host = |url: &str| {
        url.strip_prefix("https://")
            .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default())
            .map(str::to_ascii_lowercase)
    };
    let forge = host(access.server_url);
    if forge.is_none() || host(&tool.url) != forge {
        return Err(refuse(format!(
            "it has fetch_token {registry}, which is sent only to the job's own forge over https ({}), not to {}",
            access.server_url, tool.url
        )));
    }
    let value = (access.lookup)(&variable)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            refuse(format!(
                "it declares fetch token {registry}, but {variable} is missing or empty (the Actions secret {})",
                jobs::fetch_token_variable(registry)
            ))
        })?;
    if value.contains(|c: char| c == '"' || c == '\\' || c.is_control()) {
        return Err(refuse(format!(
            "{variable} holds a quote, a backslash or a control character"
        )));
    }
    // Cargo's secrets may carry the scheme; the forge's download addresses need one.
    let scheme = if value.starts_with("Bearer ") || value.starts_with("token ") {
        ""
    } else {
        "token "
    };
    Ok(Some(format!(
        "header = \"Authorization: {scheme}{value}\"\n"
    )))
}

/// The verified program of `tool` in `store`, fetched when it is not there or no longer matches.
fn kept(tool: &Tool, store: &Path, access: &Access<'_>) -> Result<PathBuf> {
    // Asked for first: a job without the secret fails also where another job left the file in the store.
    let config = authorization(tool, access)?;
    let directory = store.join(&tool.sha256);
    let file = directory.join(&tool.name);
    if digest(&file).as_deref() == Some(&tool.sha256) {
        return Ok(file);
    }
    let unwritable = |error: std::io::Error| {
        failure(format!(
            "cannot keep tool {} in {}: {error}",
            tool.name,
            directory.display()
        ))
    };
    fs::create_dir_all(&directory).map_err(unwritable)?;
    let part = tempfile::NamedTempFile::new_in(&directory).map_err(unwritable)?;
    let get = ccidb::download::Get {
        url: &tool.url,
        output: part.path(),
        resume: true,
        args: &[
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            // A network call for one file may keep a limit: this process waits for it, and no watch of standing still does.
            "--max-time",
            "300",
        ],
        environment: None,
        wait: true,
    };
    match &config {
        Some(config) => ccidb::download::fetch_with_config(&get, config),
        None => ccidb::download::fetch(&get),
    }
    .map_err(|error| failure(format!("tool {} {}: {error}", tool.name, tool.version)))?;
    let found = digest(part.path()).unwrap_or_default();
    if found != tool.sha256 {
        return Err(failure(format!(
            "tool {} {} from {} has sha256 {found}, not the declared {}: it is not run",
            tool.name, tool.version, tool.url, tool.sha256
        )));
    }
    part.persist(&file)
        .map_err(|error| failure(format!("cannot keep tool {}: {error}", tool.name)))?;
    Ok(file)
}

/// The tools of one job, in a directory of its own that lives as long as this value.
pub(crate) struct Provided {
    directory: tempfile::TempDir,
}

impl Provided {
    /// `path` with the tools' directory in front.
    pub(crate) fn path(&self, path: &OsStr) -> Result<OsString> {
        std::env::join_paths(
            std::iter::once(self.directory.path().to_owned()).chain(std::env::split_paths(path)),
        )
        .map_err(|error| failure(format!("cannot put the tools on PATH: {error}")))
    }
}

/// Fetch every declared tool. The job gets copies: nothing another job writes into the shared store lands on its `PATH`,
/// and each copy is checked again after it is made.
pub(crate) fn provide(tools: &[Tool], access: &Access<'_>) -> Result<Option<Provided>> {
    if tools.is_empty() {
        return Ok(None);
    }
    let store = store();
    let directory = tempfile::Builder::new().prefix("ccid-tools-").tempdir()?;
    for tool in tools {
        let source = kept(tool, &store, access)?;
        let copy = directory.path().join(&tool.name);
        fs::copy(&source, &copy)?;
        if digest(&copy).as_deref() != Some(&tool.sha256) {
            return Err(failure(format!(
                "tool {} changed while it was copied: it is not run",
                tool.name
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&copy, fs::Permissions::from_mode(0o555))?;
        }
        eprintln!("ccid job-run: tool {} {}", tool.name, tool.version);
    }
    Ok(Some(Provided { directory }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(url: &str) -> Tool {
        Tool {
            name: "yardcheck".into(),
            version: "1.2.3".into(),
            url: url.into(),
            sha256: "0".repeat(64),
            fetch_token: Some("example-crates".into()),
        }
    }

    fn ask(url: &str, server: &str, value: Option<&str>) -> Result<Option<String>> {
        authorization(
            &tool(url),
            &Access {
                server_url: server,
                lookup: &|name| {
                    (name == "CCID_FETCH_TOKEN_EXAMPLE_CRATES")
                        .then(|| value.map(str::to_owned))
                        .flatten()
                },
            },
        )
    }

    #[test]
    fn a_token_goes_as_a_header_to_the_jobs_own_forge_alone() {
        let forge = "https://forge.example";
        let url = "https://forge.example/o/r/releases/download/v1/yardcheck";
        for (value, header) in [
            ("abc", "token abc"),
            (" Bearer abc\n", "Bearer abc"),
            ("token abc", "token abc"),
        ] {
            assert_eq!(
                ask(url, forge, Some(value)).unwrap().unwrap(),
                format!("header = \"Authorization: {header}\"\n")
            );
        }
        for (url, server) in [
            ("https://other.example/yardcheck", forge),
            ("https://forge.example.other.example/yardcheck", forge),
            ("https://forge.example:8443/yardcheck", forge),
            (url, "http://forge.example"),
            (url, ""),
        ] {
            let error = ask(url, server, Some("secretvalue"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("own forge"), "{error}");
            assert!(!error.contains("secretvalue"), "{error}");
        }
        for value in [None, Some("  ")] {
            let error = ask(url, forge, value).unwrap_err().to_string();
            assert!(
                error.contains("CCID_FETCH_TOKEN_EXAMPLE_CRATES")
                    && error.contains("CARGO_REGISTRIES_EXAMPLE_CRATES_TOKEN"),
                "{error}"
            );
        }
        let error = ask(url, forge, Some("a\"b")).unwrap_err().to_string();
        assert!(!error.contains("a\"b"), "{error}");
    }

    #[test]
    fn a_missing_secret_fails_also_where_the_file_is_already_kept() {
        let store = tempfile::tempdir().unwrap();
        let mut tool = tool("https://forge.example/yardcheck");
        // The digest of the empty file, which is what the store holds.
        tool.sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into();
        let directory = store.path().join(&tool.sha256);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(&tool.name), b"").unwrap();
        let access = Access {
            server_url: "https://forge.example",
            lookup: &|_| None,
        };
        assert!(kept(&tool, store.path(), &access).is_err());
        tool.fetch_token = None;
        kept(&tool, store.path(), &access).unwrap();
    }

    #[test]
    fn a_fetch_token_names_a_registry() {
        let mut tool = tool("https://forge.example/yardcheck");
        validate(std::slice::from_ref(&tool)).unwrap();
        tool.fetch_token = Some("secrets.OTHER".into());
        assert!(validate(&[tool]).is_err());
    }
}
