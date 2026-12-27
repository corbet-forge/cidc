//! Tests that skip themselves end as passed, so a stored pass could stand for a run that tested nothing. A run in
//! which a test was skipped is never kept: a check gets [`VARIABLE`], a file to which a test that skips appends
//! `<test>: <why>`, and the lines of its output that say so are collected as well ([`ccidl::notices`]).
//!
//! A caller of ccid that keeps its own record of passes names a file of its own in [`VARIABLE`]: the checks still get
//! ccid's file, and what they reported is added to the caller's ([`tell`]).

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use ccidl::notices::{Notices, MOST_NOTICES};
use serde_json::{json, Value};

use crate::{failure, Result};

pub(crate) const VARIABLE: &str = "CCID_SKIPS";

/// More than this is no list of skipped tests.
const MOST_WRITTEN: u64 = 1 << 20;

/// The file the tests of `check` report to, in the job's scratch directory. Never inside the source: a new entry there
/// makes the source count as changed, and the next run would build everything again.
pub(crate) fn file(scratch: &Path, check: &str) -> PathBuf {
    scratch.join("ccid-skips").join(check)
}

/// Before a recorded run: what an earlier run reported is gone, and an empty file stands there. A run that ends without
/// one cannot say what its tests reported.
pub(crate) fn begin(file: &Path) -> Result<()> {
    if let Some(directory) = file.parent() {
        fs::create_dir_all(directory)?;
    }
    let refused =
        |error: std::io::Error| failure(format!("cannot empty {}: {error}", file.display()));
    match fs::remove_file(file) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(refused(error)),
    }
    fs::File::create_new(file).map(drop).map_err(refused)
}

/// The lines of the file the tests wrote to; `None` when it is gone, too big or no plain file (a check can leave a pipe
/// there, which would be waited for without end).
fn written(file: &Path) -> Option<String> {
    let found = fs::symlink_metadata(file).ok()?;
    if !found.is_file() || found.len() > MOST_WRITTEN {
        return None;
    }
    Some(String::from_utf8_lossy(&fs::read(file).ok()?).into_owned())
}

/// What the `check-success` event says about skipped tests. `notices` is absent when the output was not watched: the
/// run then cannot say that nothing was skipped. `reported`: the check declares `skips = "reported"`, so only what its
/// tests wrote to the file counts.
pub(crate) fn report(file: &Path, notices: Option<&Notices>, reported_only: bool) -> Value {
    let reported = written(file);
    let mut known = reported.is_some() && notices.is_some();
    let mut skipped: Vec<String> = reported
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if let Some(found) = notices {
        let found = found
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        known &= !found.incomplete;
        if !reported_only {
            skipped.extend(found.lines.iter().cloned());
        }
    }
    skipped.truncate(MOST_NOTICES);
    json!({"known": known, "skipped": skipped})
}

/// For a check that declares `skips = "reported"`: what its output said about skips all the same, so that a test that
/// forgot to report itself shows. An event of ccid's own, which no enclosing run takes for a skipped test.
pub(crate) fn unreported(
    check: &str,
    notices: Option<&Notices>,
    reported_only: bool,
) -> Option<Value> {
    let found = notices?
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let first = found.lines.first().filter(|_| reported_only)?;
    let message = format!(
        "{} line(s) speak of a skip, not reported through {VARIABLE}; the verdict is stored because the check declares skips = \"reported\"; the first: {first}",
        found.count
    );
    Some(
        json!({"event": "skip-lines-unreported", "check": check, "count": found.count, "message": message}),
    )
}

/// The skipped tests a [`report`] names; `None` when it cannot say that there were none.
pub(crate) fn said(report: &Value) -> Option<Vec<String>> {
    let skipped: Vec<String> = report["skipped"]
        .as_array()?
        .iter()
        .filter_map(|line| line.as_str().map(str::to_owned))
        .collect();
    (report["known"] == true || !skipped.is_empty()).then_some(skipped)
}

/// Adds what the run of `check` found to the file a caller named in [`VARIABLE`], whichever way the check was run.
/// `None`: the run does not say, and the caller reads that.
pub(crate) fn tell(file: &Path, check: &str, skipped: Option<&[String]>) -> Result<()> {
    let lines = match skipped {
        Some([]) => return Ok(()),
        Some(skipped) => skipped.to_vec(),
        None => vec![format!(
            "{check}: the run does not say whether a test was skipped"
        )],
    };
    let refused = |why: String| {
        failure(format!(
            "cannot add the skipped tests to {VARIABLE} {}: {why}",
            file.display()
        ))
    };
    // Only a plain file is written to: opening a pipe would wait for a reader, and a link leads elsewhere.
    match fs::symlink_metadata(file) {
        Ok(found) if !found.is_file() => return Err(refused("not a file".to_owned())),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(refused(error.to_string()))
        }
        _ => {}
    }
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(file)
        .and_then(|mut open| lines.iter().try_for_each(|line| writeln!(open, "{line}")))
        .map_err(|error| refused(error.to_string()))
}

/// Why the last run of `check` may not be kept, with every line that says a test was skipped (one from [`VARIABLE`]
/// starts with the test's name), or that the run does not say. `None`: nothing was skipped.
#[cfg(test)]
pub(crate) fn refusal(root: &Path, check: &str) -> Option<(String, Vec<String>)> {
    refusal_in(&root.join(".ccid"), check)
}

/// [`refusal`] reading from `state` (`<state>/results/<check>.jsonl`).
pub(crate) fn refusal_in(state: &Path, check: &str) -> Option<(String, Vec<String>)> {
    match from_receipt_in(state, check) {
        Some(skipped) if skipped.is_empty() => None,
        Some(skipped) => Some((
            format!(
                "{} line(s) say a test was skipped: {}",
                skipped.len(),
                skipped.join("; ")
            ),
            skipped,
        )),
        None => Some((
            "the run does not say whether a test was skipped".to_owned(),
            Vec::new(),
        )),
    }
}

/// The tests the last successful run of `check` skipped, from its receipt in `state`; `None` when the receipt does not say.
pub(crate) fn from_receipt_in(state: &Path, check: &str) -> Option<Vec<String>> {
    let text = fs::read_to_string(state.join("results").join(format!("{check}.jsonl"))).ok()?;
    let event = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .rfind(|event| event["event"] == "check-success" && event["check"] == check)?;
    said(&event["skips"])
}

/// [`from_receipt_in`] after a cached run. A check answered by a stored verdict has a receipt of its own, and only a run
/// in which no test was skipped is ever stored.
pub(crate) fn answered_in(state: &Path, check: &str) -> Option<Vec<String>> {
    let text = fs::read_to_string(state.join("results").join(format!("{check}.jsonl"))).ok()?;
    let stored = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|event| event["event"] == "verdict-hit" && event["check"] == check);
    if stored {
        return Some(Vec::new());
    }
    from_receipt_in(state, check)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_cannot_say_does_not_say_that_nothing_was_skipped() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("skips");
        let quiet = Notices::default();
        // No file where `begin` left one, output that was not watched, output not read to its end.
        assert_eq!(said(&report(&file, Some(&quiet), false)), None);
        begin(&file).unwrap();
        assert_eq!(said(&report(&file, Some(&quiet), false)), Some(Vec::new()));
        assert_eq!(said(&report(&file, None, false)), None);
        quiet.lock().unwrap().incomplete = true;
        assert_eq!(said(&report(&file, Some(&quiet), false)), None);
    }

    #[test]
    fn a_check_that_reports_its_skips_is_judged_by_the_file_and_tells_the_lines() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("skips");
        begin(&file).unwrap();
        let heard = Notices::default();
        {
            let mut found = heard.lock().unwrap();
            found.lines.push("heads skipped on gitlab".to_owned());
            found.count = 1;
        }
        assert_eq!(said(&report(&file, Some(&heard), true)), Some(Vec::new()));
        assert_eq!(
            said(&report(&file, Some(&heard), false)),
            Some(vec!["heads skipped on gitlab".to_owned()])
        );
        let line = unreported("test", Some(&heard), true).unwrap().to_string();
        assert!(
            line.contains("1 line(s) speak of a skip") && line.contains("heads skipped on gitlab")
        );
        assert!(!ccidl::notices::is_skip_notice(&line), "{line}");
        assert!(unreported("test", Some(&heard), false).is_none());
        std::fs::write(&file, "t_net: no network\n").unwrap();
        assert_eq!(
            said(&report(&file, Some(&heard), true)),
            Some(vec!["t_net: no network".to_owned()])
        );
        // Output that was not read to its end still cannot say.
        std::fs::write(&file, "").unwrap();
        heard.lock().unwrap().incomplete = true;
        assert_eq!(said(&report(&file, Some(&heard), true)), None);
    }
}
