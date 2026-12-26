//! The files ccid makes inside a checkout never count as changes of it: they are named in the repository's own exclude
//! file, which no commit carries, so neither `git status` nor `git add -A` sees them. A repository ccid made nothing in
//! is not written to.

use ccidt::float::locks::git;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// How the generated moon files begin.
const MARKER: &str = "# ccid-generated:";

/// [`ignore`] now, for what an earlier run left, and again when the run ends, for what it made.
pub(crate) struct Ignored(PathBuf);

impl Ignored {
    pub(crate) fn of(root: &Path) -> Self {
        ignore(root);
        Self(root.to_owned())
    }
}

impl Drop for Ignored {
    fn drop(&mut self) {
        ignore(&self.0);
    }
}

/// Name ccid's files in `info/exclude`. A moon file somebody else wrote is left as it is. Nothing here fails a check.
fn ignore(root: &Path) {
    let ours =
        |name: &str| fs::read_to_string(root.join(name)).is_ok_and(|text| text.starts_with(MARKER));
    let mut lines: Vec<&str> = [
        (root.join(".ccid").is_dir(), "/.ccid/"),
        (root.join(".moon/cache").is_dir(), "/.moon/cache/"),
        (ours("moon.yml"), "/moon.yml"),
        (ours(".moon/workspace.yml"), "/.moon/workspace.yml"),
    ]
    .into_iter()
    .filter_map(|(made, line)| made.then_some(line))
    .collect();
    if lines.is_empty() {
        return;
    }
    // In a linked worktree this names the common folder's file, which is the one git reads there.
    let Ok(file) = git(root, &["rev-parse", "--git-path", "info/exclude"]) else {
        return;
    };
    let file = root.join(file.trim());
    let text = fs::read_to_string(&file).unwrap_or_default();
    lines.retain(|line| !text.lines().any(|known| known == *line));
    if lines.is_empty() {
        return;
    }
    let start = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let _ = file
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::OpenOptions::new().create(true).append(true).open(&file))
        .and_then(|mut file| writeln!(file, "{start}{}", lines.join("\n")));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(root: &Path) -> String {
        git(root, &["status", "--porcelain", "--untracked-files=all"]).unwrap()
    }

    fn repository() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        git(directory.path(), &["init", "-q"]).unwrap();
        directory
    }

    fn put(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn what_ccid_makes_is_no_change_of_the_tree_and_is_named_once() {
        let directory = repository();
        let root = directory.path();
        ignore(root);
        assert!(!fs::read_to_string(root.join(".git/info/exclude"))
            .unwrap_or_default()
            .contains(".ccid"));
        let run = Ignored::of(root);
        put(root, ".ccid/a", "x");
        put(root, ".moon/cache/b", "x");
        put(root, ".moon/workspace.yml", "# ccid-generated: x\n");
        put(root, "moon.yml", "# ccid-generated: x\n");
        drop(run);
        ignore(root);
        assert_eq!(status(root).trim(), "");
        let exclude = fs::read_to_string(root.join(".git/info/exclude")).unwrap();
        assert_eq!(exclude.matches("/.ccid/").count(), 1);
    }

    #[test]
    fn a_moon_file_of_the_repository_stays_visible() {
        let directory = repository();
        let root = directory.path();
        put(root, "moon.yml", "tasks: {}\n");
        put(root, ".moon/workspace.yml", "projects: []\n");
        ignore(root);
        assert!(status(root).contains("moon.yml"));
        assert!(status(root).contains(".moon/workspace.yml"));
    }

    #[test]
    fn a_linked_worktree_is_covered_by_the_file_git_reads_there() {
        let directory = repository();
        let root = directory.path();
        put(root, "a", "x");
        git(root, &["add", "a"]).unwrap();
        git(
            root,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "a",
            ],
        )
        .unwrap();
        let other = tempfile::tempdir().unwrap();
        let linked = other.path().join("linked");
        git(
            root,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                linked.to_str().unwrap(),
            ],
        )
        .unwrap();
        put(&linked, ".ccid/a", "x");
        ignore(&linked);
        assert_eq!(status(&linked).trim(), "");
    }
}
