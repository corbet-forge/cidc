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

/// Requests made of a server that answers badly before the address is given up.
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
    /// Without this the job cannot go on: our own forge being away (see [`forge_away`]) is then waited for, without a
    /// total limit. A caller that can do without the answer leaves it off.
    pub wait: bool,
}

/// curl's exits for a connection that said nothing: the name, the connect, a broken or silent transfer.
const SILENT: &[i32] = &[6, 7, 18, 28, 35, 52, 55, 56];
/// What the edge in front of our forge answers while the forge itself is away or restarting.
const EDGE: &[&str] = &["502", "503", "504"];
/// The pause between two asks of a silent server grows to this many times the first.
const WAIT_PAUSES: u32 = 30;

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

/// Whether the failure to read `url` means that our own forge is away: the address is ours ([`ccidl::fleet::own_forge`])
/// and the forge gives no proper answer to `/api/healthz` either (`/api/v1/version` wants a login at our edge). With such an answer the fault is the one request's.
pub fn forge_away(url: &str, environment: Option<&Environment>) -> bool {
    let own_environment;
    let environment = match environment {
        Some(environment) => environment,
        None => {
            own_environment = std::env::vars_os().collect::<Environment>();
            &own_environment
        }
    };
    if !ccidl::fleet::own_forge(environment, url) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let answered = Command::new("curl")
        .env_clear()
        .envs(environment)
        .args(["-q", "--silent", "--fail", "--location"])
        .args(["--connect-timeout", "30", "--max-time", "60", "--"])
        .arg(format!("{scheme}://{host}/api/healthz"))
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("\"status\"")
        });
    !answered
}

pub(crate) fn pause(environment: Option<&Environment>) -> Duration {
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
/// than 408 and 429; see [`Get::wait`] for our own forge being away. Every other server has the bounded attempts. The error is one line naming the address, never a header or a credential.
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
    let mut waited = 0;
    let mut waiting = None;
    loop {
        let mut command = Command::new("curl");
        if let Some(environment) = get.environment {
            command.env_clear().envs(environment);
        }
        command.args(["-q", "--silent", "--show-error", "--fail", "--location"]);
        command.args(["--connect-timeout", "30", "--write-out", "%{http_code}"]);
        // A connection that moves nothing for a minute is silent: it is ended and asked again.
        command.args(["--speed-limit", "1", "--speed-time", "60"]);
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
        // An error answer of the server (4xx, 5xx) is an answer; a transfer that broke under a good one is not.
        let silent = SILENT.contains(&exit) && !status.starts_with(['4', '5']);
        let unanswered = silent || EDGE.contains(&status.as_str());
        if get.wait && unanswered && !restart && forge_away(get.url, get.environment) {
            waiting.get_or_insert_with(|| {
                ccidl::wait::begin(
                    "forge",
                    format!("an answer from {}", printable(get.url)),
                    None,
                )
            });
            waited = (waited + 1).min(WAIT_PAUSES);
            eprintln!(
                "ccid: no answer from {} (HTTP {status}, curl exit {exit}); waiting",
                printable(get.url)
            );
            std::thread::sleep(step * waited);
            continue;
        }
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
