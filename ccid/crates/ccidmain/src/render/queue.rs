//! `[queue]`: the landing queue of a repository. `.forgejo/workflows/queue.yml` runs `cidq run`, the release the channel
//! names (`tools.cidq`), and its lander starts what a push to main would have started by itself.
use super::{metadata, FORGEJO_DIRECTORY, GENERATED_MARKER};
use crate::{failure, Result};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path, path::PathBuf};

const TEMPLATE: &str = include_str!("queue.yml");

#[derive(Debug, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Queue {
    /// Workflows (file names) the lander starts after a landing, each under its own push `paths`. A push with the job
    /// token starts none.
    pub after_land: Vec<String>,
}

pub(super) fn workflow(
    repo: &Path,
    queue: &Queue,
    gates: &[String],
    outputs: &BTreeMap<PathBuf, String>,
) -> Result<String> {
    if gates.is_empty() {
        return Err(failure(
            "[queue] needs a Forgejo verdict job: the queue has no workflow to judge a batch with",
        ));
    }
    let gates: Vec<String> = gates.iter().map(|name| format!("{name}.yml")).collect();
    let mut starts = String::new();
    for name in &queue.after_land {
        let relative = PathBuf::from(format!("{FORGEJO_DIRECTORY}/{name}"));
        let plain = name.ends_with(".yml")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
        let text = match outputs.get(&relative) {
            Some(text) => Some(text.clone()),
            None if plain && metadata(&repo.join(&relative))?.is_some() => {
                Some(fs::read_to_string(repo.join(&relative))?)
            }
            None => None,
        };
        let text = text.ok_or_else(|| {
            failure(format!(
                "[queue] after_land names {name}, which is no workflow of this repository"
            ))
        })?;
        if !text
            .lines()
            .any(|line| line.trim_end().starts_with("  workflow_dispatch:"))
        {
            return Err(failure(format!(
                "[queue] after_land names {name}, which has no manual start (on: workflow_dispatch)"
            )));
        }
        let paths = push_paths(&text);
        let start = format!("start {name}");
        starts.push_str("          ");
        if paths.is_empty() {
            starts.push_str(&start);
        } else {
            starts.push_str("git diff --quiet \"$base\" \"$sha\" --");
            for path in paths {
                starts.push_str(&format!(" ':(glob){path}'"));
            }
            starts.push_str(&format!(" || {start}"));
        }
        starts.push('\n');
    }
    if !starts.is_empty() {
        starts = format!(
            r#"          # What a push to main started by itself, the token's push does not: started here.
          late=0
          start() {{
            printf 'Authorization: token %s\n' "$QUEUE_TOKEN" | curl -q -fsS --retry 3 --max-time 60 -H @- -H 'Content-Type: application/json' -d '{{"ref":"main"}}' \
              "$QUEUE_FORGE/api/v1/repos/$QUEUE_REPO/actions/workflows/$1/dispatches" || {{ echo "queue: $sha has landed, but $1 did not start" >&2; late=1; }}
          }}
{starts}          exit "$late"
"#
        );
    }
    Ok(format!(
        "{GENERATED_MARKER}{}",
        TEMPLATE
            .replace("CCID_WORKFLOWS", &gates.join(" "))
            .replace("          CCID_AFTER_LAND\n", &starts)
    ))
}

/// The `paths` of the `push` trigger, as written. Empty where there is none, or one is negated or cannot be quoted:
/// the workflow is then started after every landing.
fn push_paths(text: &str) -> Vec<String> {
    // A comment or an empty line ends neither the trigger nor its list.
    let mut lines = text
        .lines()
        .filter(|line| !matches!(line.trim_start().chars().next(), None | Some('#')))
        .skip_while(|line| line.trim_end() != "  push:");
    lines.next();
    let mut paths = Vec::new();
    let mut listed = false;
    for line in lines.take_while(|line| line.starts_with("    ")) {
        match line.trim().strip_prefix("- ") {
            Some(item) if listed => match path_item(item.trim()) {
                Some(path) => paths.push(path),
                None => return Vec::new(),
            },
            _ => listed = line.trim_end() == "    paths:",
        }
    }
    paths
}

/// One path as written, without the comment behind it. None where the pathspec cannot say the same.
fn path_item(item: &str) -> Option<String> {
    let (path, rest) = match item.chars().next() {
        Some(quote @ ('"' | '\'')) => item[1..].split_once(quote)?,
        _ => item.split_at(item.find(" #").unwrap_or(item.len())),
    };
    let rest = rest.trim_start();
    let plain = !path.starts_with('!') && !path.contains(['\'', '\\']);
    (plain && (rest.is_empty() || rest.starts_with('#'))).then(|| path.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::push_paths;

    #[test]
    fn comments_and_empty_lines_do_not_end_or_join_a_path_list() {
        let text = "on:\n  push:\n    paths:\n      - 'a/**' # why\n      # more\n\n# even here\n      - b.nix # why\n      - \"c # d\"\n  workflow_dispatch:\n";
        assert_eq!(push_paths(text), ["a/**", "b.nix", "c # d"]);
        assert!(push_paths("  push:\n    paths:\n      - a\n      - '!b'\n").is_empty());
    }
}
