//! Runner labels beside the system's. A job that needs something not every runner of its system offers says so in
//! `runs-on`, but only with the labels the release channel lists under `runner_labels`: what nobody offers is never
//! asked for, so a repository rendered without our channel keeps plain `runs-on: <label>` and no job waits for ever.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The labels a render writes, in the order it writes them. The bit of a label is its position.
pub(super) const LABELS: [&str; 4] = ["nix", "signing", "registry", "waits"];
const NIX: u8 = 1;
const SIGNING: u8 = 2;
const REGISTRY: u8 = 4;
const WAITS: u8 = 8;
/// Every label offered: what `--check` renders, to know all a job may ask for.
pub(super) const ALL: u8 = NIX | SIGNING | REGISTRY | WAITS;

/// The labels of `channel` (the parsed release channel); unknown names and a missing list offer nothing.
pub(super) fn offered(channel: Option<&serde_json::Value>) -> u8 {
    channel
        .and_then(|channel| channel.get("runner_labels")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|name| LABELS.iter().position(|label| name.as_str() == Some(label)))
        .fold(0, |bits, index| bits | 1 << index)
}

/// What one job of one rendered workflow needs.
fn needs(
    file: &Path,
    pipeline: bool,
    job: &str,
    parsed: &crate::Manifest,
    jobs: &BTreeMap<String, crate::jobs::Plan>,
) -> u8 {
    if pipeline {
        // The hand-off jobs start the host unit that holds the keys; the others named here make something public.
        let release_job = job == "release" && file.ends_with("deliver.yml");
        return if job.starts_with("deliver-") || job.starts_with("rollback-") || job == "handoff" {
            SIGNING
        } else if job == "promote" || release_job {
            REGISTRY
        } else {
            0
        };
    }
    let Some(plan) = jobs.get(job) else {
        // The one job the render adds to a workflow of declared jobs.
        return if job == "queue" { WAITS } else { 0 };
    };
    let mut bits = 0;
    if job.starts_with("release") && job.ends_with("-promote") {
        bits |= REGISTRY;
    }
    if plan.checks.iter().any(|check| {
        parsed
            .checks
            .get(check)
            .is_some_and(|check| check.kind == "nix")
    }) {
        bits |= NIX;
    }
    bits
}

/// Write the offered labels a job needs into its `runs-on`.
pub(super) fn apply(
    outputs: &mut BTreeMap<PathBuf, String>,
    parsed: &crate::Manifest,
    jobs: &BTreeMap<String, crate::jobs::Plan>,
    offered: u8,
) {
    if offered == 0 {
        return;
    }
    for (file, body) in outputs.iter_mut() {
        if file.extension().is_none_or(|extension| extension != "yml") {
            continue;
        }
        let pipeline = super::pipeline::is_pipeline_workflow(body);
        let mut in_jobs = false;
        let mut job = String::new();
        let lines: Vec<String> = body
            .split('\n')
            .map(|line| {
                if !line.starts_with(' ') && !line.is_empty() && !line.starts_with('#') {
                    in_jobs = line == "jobs:";
                } else if let Some(name) = line
                    .strip_prefix("  ")
                    .filter(|rest| !rest.starts_with(' '))
                    .and_then(|rest| rest.strip_suffix(':'))
                {
                    job = name.to_owned();
                } else if let Some(label) = line.strip_prefix("    runs-on: ").filter(|_| in_jobs) {
                    let bits = needs(file, pipeline, &job, parsed, jobs) & offered;
                    if bits != 0 {
                        let extra: Vec<&str> = LABELS
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| bits & (1 << index) != 0)
                            .map(|(_, label)| *label)
                            .collect();
                        return format!("    runs-on: [{label}, {}]", extra.join(", "));
                    }
                }
                line.to_owned()
            })
            .collect();
        *body = lines.join("\n");
    }
}

/// Whether `actual` is `expected` with any of the extra labels of a `runs-on` list left out: a committed file stays
/// right when the channel's list grows or shrinks. `expected` is rendered with every label offered.
pub(super) fn fits(actual: &str, expected: &str) -> bool {
    let mut actual = actual.split('\n');
    let mut expected = expected.split('\n');
    loop {
        match (actual.next(), expected.next()) {
            (None, None) => return true,
            (Some(a), Some(e)) if a == e || runs_on_fits(a, e) => {}
            _ => return false,
        }
    }
}

fn runs_on_fits(actual: &str, expected: &str) -> bool {
    const KEY: &str = "    runs-on: ";
    let (Some(actual), Some(expected)) = (actual.strip_prefix(KEY), expected.strip_prefix(KEY))
    else {
        return false;
    };
    let Some(expected) = expected
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return false;
    };
    let mut expected = expected.split(", ");
    let base = expected.next().unwrap_or_default();
    if actual == base {
        return true;
    }
    let Some(actual) = actual
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return false;
    };
    let mut actual = actual.split(", ");
    // In the order of the render, each label at most once.
    actual.next() == Some(base) && actual.all(|label| expected.any(|offered| offered == label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_channel_offers_only_the_labels_it_lists() {
        assert_eq!(offered(None), 0);
        assert_eq!(offered(Some(&serde_json::json!({"default": {}}))), 0);
        assert_eq!(
            offered(Some(
                &serde_json::json!({"runner_labels": ["waits", "nix", "linux"]})
            )),
            NIX | WAITS
        );
    }

    #[test]
    fn a_runs_on_list_may_hold_any_of_the_labels_the_job_needs() {
        let full = "jobs:\n    runs-on: [linux, nix, waits]\n";
        for good in [
            "linux",
            "[linux]",
            "[linux, nix]",
            "[linux, waits]",
            "[linux, nix, waits]",
        ] {
            assert!(
                fits(&format!("jobs:\n    runs-on: {good}\n"), full),
                "{good}"
            );
        }
        for bad in [
            "macos",
            "[linux, signing]",
            "[macos, nix]",
            "[linux, nix, nix]",
            "[linux, waits, nix]",
        ] {
            assert!(
                !fits(&format!("jobs:\n    runs-on: {bad}\n"), full),
                "{bad}"
            );
        }
        // Nothing may be added to a job that needs nothing.
        assert!(!fits("    runs-on: [linux, nix]", "    runs-on: linux"));
    }
}
