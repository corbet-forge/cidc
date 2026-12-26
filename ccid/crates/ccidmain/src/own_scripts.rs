//! A repository that still brings its own job script: a notice of `ccid render` and `ccid check`, never a failure.
//! See docs/rendering.md.
use crate::jobs::Job;
use std::{collections::BTreeMap, fs, path::Path};

/// What a script line does that ccid's own runtime makes unnecessary or harmful.
fn finding(script: &str) -> Option<&'static str> {
    let lines = || {
        script
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
    };
    if lines().any(|line| line.starts_with("ln ") && line.contains(".moon/cache")) {
        Some("it links .moon/cache, so no result is taken from or kept in the result cache")
    } else if lines().any(|line| line.starts_with("flock ") && !line.contains("install.lock")) {
        Some("it takes a lock of its own, so a second job of the repository may wait for the first")
    } else {
        None
    }
}

/// One line for every job that runs a script of the repository instead of the declared checks.
pub(crate) fn notices(repo: &Path, jobs: &BTreeMap<String, Job>) -> Vec<String> {
    jobs.iter()
        .filter_map(|(name, job)| {
            let command = job.own_command()?;
            let file = command.iter().find(|word| repo.join(word).is_file())?;
            let found = fs::read_to_string(repo.join(file))
                .ok()
                .and_then(|script| finding(&script))
                .map(|what| format!("; {what}"))
                .unwrap_or_default();
            Some(format!(
                "job {name} runs its own script {file}{found}. ccid does this itself: command = [\"ccid:run-declared-checks\"], tools and cache folders under [runtime], delete the script, ccid render"
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::finding;

    #[test]
    fn a_linked_moon_folder_and_a_lock_are_named_and_a_comment_is_not() {
        let link = "mkdir -p .moon/cache\nln -s \"$state/moon-cache/hashes\" .moon/cache/hashes\n";
        assert!(finding(link).unwrap().contains(".moon/cache"));
        assert!(finding("exec 9>\"$state/lock\"\nflock -w 5 9\n")
            .unwrap()
            .contains("lock"));
        assert_eq!(finding("# flock 9\nccid check\n"), None);
    }
}
