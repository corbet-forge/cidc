//! Every file and every API answer ccid reads over the network goes through [`fetch`]: one way of trying again. Uploads
//! and publishing calls do not: they are never repeated blindly (`release/forge.rs`). The shell texts ccid renders carry
//! the same rules as `ccid_get` (ccidmain, `render/fetch.sh`).

use std::{
    ffi::OsString,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use ccidl::Environment;

/// Requests made for one address before it is given up.
pub const ATTEMPTS: u32 = 5;

/// The pause before attempt n+1 is n times this; `CCID_RETRY_PAUSE` (whole seconds) replaces it.
const PAUSE_SECONDS: u64 = 2;

/// One thing to read.
pub struct Get<'a> {
    pub url: &'a str,
    pub output: &'a Path,
    /// Continue the partial file of a broken attempt. Only for a caller that checks the checksum of the result.
    pub resume: bool,
    /// Further curl arguments (headers, protocol and time limits).
    pub args: &'a [&'a str],
    /// The environment curl runs in; `None` for this process's own.
    pub environment: Option<&'a Environment>,
}

/// The address as it may be printed: without credentials and without a query.
fn printable(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let host = host.rsplit('@').next().unwrap_or_default();
            format!("{scheme}://{host}{path}")
        }
        None => url.to_owned(),
    }
}

fn pause(environment: Option<&Environment>) -> Duration {
    let name = OsString::from("CCID_RETRY_PAUSE");
    let set = match environment {
        Some(environment) => environment.get(&name).cloned(),
        None => std::env::var_os(&name),
    };
    let seconds = set
        .and_then(|value| value.to_str()?.parse().ok())
        .unwrap_or(PAUSE_SECONDS);
    Duration::from_secs(seconds)
}

/// Read `get.url` into `get.output`. Every failure is tried again with a growing pause, except an HTTP answer 4xx other
/// than 408 and 429. The error is one line naming the address, never a header or a credential.
pub fn fetch(get: &Get<'_>) -> Result<(), String> {
    transfer(get, None)
}

/// [`fetch`] with a curl configuration that curl reads on its standard input: how a credential reaches it without being an
/// argument. curl does not send an `Authorization` header of the configuration to another host a redirect leads to.
pub fn fetch_with_config(get: &Get<'_>, config: &str) -> Result<(), String> {
    transfer(get, Some(config))
}

fn run(mut command: Command, config: Option<&str>) -> std::io::Result<std::process::Output> {
    let Some(config) = config else {
        return command.output();
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // A curl that ended without reading says why itself.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.as_bytes());
    }
    child.wait_with_output()
}

fn transfer(get: &Get<'_>, config: Option<&str>) -> Result<(), String> {
    let step = pause(get.environment);
    let mut attempt = 1;
    loop {
        let mut command = Command::new("curl");
        if let Some(environment) = get.environment {
            command.env_clear().envs(environment);
        }
        command.args(["-q", "--silent", "--show-error", "--fail", "--location"]);
        command.args(["--connect-timeout", "30", "--write-out", "%{http_code}"]);
        command.args(get.args);
        if config.is_some() {
            command.args(["--config", "-"]);
        }
        let resumed = get.resume && fs::metadata(get.output).is_ok_and(|data| data.len() > 0);
        if resumed {
            command.args(["--continue-at", "-"]);
        }
        command
            .arg("--output")
            .arg(get.output)
            .arg("--")
            .arg(get.url);
        let result = run(command, config)
            .map_err(|error| format!("cannot run curl for {}: {error}", printable(get.url)))?;
        if result.status.success() {
            return Ok(());
        }
        let status = String::from_utf8_lossy(&result.stdout).trim().to_owned();
        let exit = result.status.code().unwrap_or(-1);
        // A server that will not continue the file (33, or 416): the next attempt starts over.
        let restart = resumed && (exit == 33 || status == "416");
        if restart {
            let _ = fs::remove_file(get.output);
        }
        let refused = status.len() == 3
            && status.starts_with('4')
            && !matches!(status.as_str(), "408" | "429");
        if attempt >= ATTEMPTS || (refused && !restart) {
            return Err(format!(
                "download of {} failed after {attempt} attempt(s): HTTP {status}, curl exit {exit}",
                printable(get.url)
            ));
        }
        eprintln!(
            "ccid: download of {} failed (HTTP {status}, curl exit {exit}), attempt {attempt} of {ATTEMPTS}; trying again",
            printable(get.url)
        );
        std::thread::sleep(step * attempt);
        attempt += 1;
    }
}

/// The store of released programs shared by the jobs of one runner: the first of the tool root, the user's cache and the
/// temporary directory that can be written. `lookup` reads the job's environment.
pub fn tool_store(lookup: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
    [
        set("CCID_TOOL_ROOT").map(PathBuf::from),
        set("XDG_CACHE_HOME").map(PathBuf::from),
        set("HOME").map(|home| PathBuf::from(home).join(".cache")),
    ]
    .into_iter()
    .flatten()
    .map(|root| root.join("ccid-declared-tools"))
    .find(|store| fs::create_dir_all(store).is_ok() && tempfile::tempfile_in(store).is_ok())
    .unwrap_or_else(|| std::env::temp_dir().join("ccid-declared-tools"))
}

#[cfg(test)]
mod tests;
