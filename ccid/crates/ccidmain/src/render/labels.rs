//! Runner labels beside the system's. A job that needs something not every runner of its system offers says so in
//! `runs-on`, but only with the labels the release channel lists under `runner_labels`: what nobody offers is never
//! asked for, so a repository rendered without our channel keeps plain `runs-on: <label>` and no job waits for ever.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// The labels a render writes, in the order it writes them. The bit of a label is its position.
pub(super) const LABELS: [&str; 3] = ["nix", "signing", "waits"];
const NIX: u8 = 1;
const SIGNING: u8 = 2;
const WAITS: u8 = 4;
/// Every label offered: what `--check` renders, to know all a job may ask for.
pub(super) const ALL: u8 = NIX | SIGNING | WAITS;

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
    pipeline: bool,
    job: &str,
    parsed: &crate::Manifest,
    jobs: &BTreeMap<String, crate::jobs::Plan>,
) -> u8 {
    if pipeline {
        // The hand-off jobs start the host unit that holds the keys. No job writes to a package registry: the job token
        // cannot, and that unit publishes there.
        return if job.starts_with("deliver-") || job.starts_with("rollback-") || job == "handoff" {
            SIGNING
        } else {
            0
        };
    }
    let Some(plan) = jobs.get(job) else {
        // The one job the render adds to a workflow of declared jobs.
        return if job == "queue" { WAITS } else { 0 };
    };
    let nix = plan.checks.iter().any(|check| {
        parsed
            .checks
            .get(check)
            .is_some_and(|check| check.kind == "nix")
    });
    if nix {
        NIX
    } else {
        0
    }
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
                    let bits = needs(pipeline, &job, parsed, jobs) & offered;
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

/// Take the labels the channel does not offer out of every `runs-on` list, and name the ones taken out.
pub(super) fn restrict(outputs: &mut BTreeMap<PathBuf, String>, offered: u8) -> Vec<&'static str> {
    let mut missing = 0u8;
    for body in outputs.values_mut() {
        let lines: Vec<String> = body
            .split('\n')
            .map(|line| {
                let Some(list) = line
                    .strip_prefix("    runs-on: [")
                    .and_then(|rest| rest.strip_suffix(']'))
                else {
                    return line.to_owned();
                };
                let mut entries = list.split(", ");
                let base = entries.next().unwrap_or_default();
                let kept: Vec<&str> = entries
                    .filter(
                        |entry| match LABELS.iter().position(|label| label == entry) {
                            Some(index) if offered & (1 << index) == 0 => {
                                missing |= 1 << index;
                                false
                            }
                            _ => true,
                        },
                    )
                    .collect();
                if kept.is_empty() {
                    format!("    runs-on: {base}")
                } else {
                    format!("    runs-on: [{base}, {}]", kept.join(", "))
                }
            })
            .collect();
        *body = lines.join("\n");
    }
    LABELS
        .iter()
        .enumerate()
        .filter(|(index, _)| missing & (1 << index) != 0)
        .map(|(_, label)| *label)
        .collect()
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
    use std::path::Path;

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
    fn what_the_channel_does_not_offer_is_left_out_and_named() {
        let mut outputs = BTreeMap::from([(
            PathBuf::from("ci.yml"),
            "    runs-on: [linux, nix, waits]\n    runs-on: [linux, signing]\n".to_owned(),
        )]);
        assert_eq!(restrict(&mut outputs, WAITS), ["nix", "signing"]);
        assert_eq!(
            outputs[Path::new("ci.yml")],
            "    runs-on: [linux, waits]\n    runs-on: linux\n"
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
