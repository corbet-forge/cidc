//! buildinputs: every repository path a delivered configuration reads must be a build input.
//!
//! A publication runs only when a path of a declared list of build inputs changed. A Nix file under those inputs that reads
//! a repository file outside the list (`${../tools/x/y.sh}`) would make a change of that file deliver nothing. The check reads
//! every `.nix` file under the build inputs, takes its path literals (`./x`, `../x`; comments left out), and reports each
//! existing repository path that no build input covers.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Whitespace as Python's `str.split()` and `\s` see it: Unicode white space plus the four separator controls.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Python's text mode turns `\r\n` and a lone `\r` into `\n`.
pub fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The words of `VAR="..."` (the first line that starts with `VAR="` and has a closing quote; the value may span lines).
pub fn read_list(text: &str, var: &str) -> Option<Vec<String>> {
    let text = universal_newlines(text);
    let head = format!("{var}=\"");
    let mut rest = text.as_str();
    loop {
        if let Some(value) = rest.strip_prefix(head.as_str())
            && let Some(end) = value.find('"')
        {
            return Some(
                value[..end]
                    .split(is_space)
                    .filter(|w| !w.is_empty())
                    .map(str::to_string)
                    .collect(),
            );
        }
        rest = &rest[rest.find('\n')? + 1..];
    }
}

/// `path` equals a prefix or lies under one.
pub fn under<S: AsRef<str>>(path: &str, prefixes: &[S]) -> bool {
    prefixes.iter().any(|p| {
        let p = p.as_ref();
        path == p || path.starts_with(&format!("{}/", p.trim_end_matches('/')))
    })
}

/// Python's `os.path.normpath` for a relative path.
pub fn normpath(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

fn wide(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-' | '/')
}

fn narrow(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-')
}

fn blocks_start(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '}' | '"' | '\'' | '/' | '.')
}

/// The code of a line: everything from a `#` that starts the line or follows white space is a comment.
pub fn strip_comment(line: &str) -> &str {
    let mut prev: Option<char> = None;
    for (i, c) in line.char_indices() {
        if c == '#' && prev.is_none_or(is_space) {
            return &line[..i];
        }
        prev = Some(c);
    }
    line
}

/// The path literals of a line of code: `./x` and `../x`, not directly after a name character, `$`, `}`, a quote, `/` or `.`.
pub fn literals(code: &str) -> Vec<String> {
    let chars: Vec<char> = code.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let at_start = chars[i] == '.' && (i == 0 || !blocks_start(chars[i - 1]));
        if at_start {
            let plen = if chars[i..].starts_with(&['.', '.', '/']) {
                3
            } else if chars[i..].starts_with(&['.', '/']) {
                2
            } else {
                0
            };
            if plen > 0 {
                let mut end = i + plen;
                while end < chars.len() && wide(chars[end]) {
                    end += 1;
                }
                if let Some(last) = (i + plen..end).rev().find(|&k| narrow(chars[k])) {
                    found.push(chars[i..=last].iter().collect());
                    i = last + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    found
}

/// The configuration of one check.
pub struct Check<'a> {
    pub root: &'a Path,
    /// Paths (files or directories) that are build inputs.
    pub built: &'a [String],
    /// `.nix` files under the build inputs whose literals only feed checks and are left out.
    pub not_delivered: &'a [String],
    /// Targets that are never part of a delivered configuration (prefixes).
    pub not_delivered_targets: &'a [String],
}

/// Every `.nix` file below `root` as a path relative to it. `.git` is not entered, symlinks to directories are not followed.
fn nix_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel_name = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            let is_dir = if meta.file_type().is_symlink() {
                if fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()) {
                    continue;
                }
                false
            } else {
                meta.is_dir()
            };
            if is_dir {
                if name != ".git" {
                    stack.push((entry.path(), rel_name));
                }
            } else if name.ends_with(".nix") {
                out.push(rel_name);
            }
        }
    }
    out
}

/// Lines of a file as Python's text mode yields them, with their numbers from 1.
fn numbered_lines(text: &str) -> impl Iterator<Item = (usize, String)> {
    let text = universal_newlines(text);
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.into_iter().enumerate().map(|(n, l)| (n + 1, l))
}

impl Check<'_> {
    /// The uncovered paths, as `<path> <- <file>:<line>`, sorted and without duplicates. A file that cannot be read is an error.
    pub fn run(&self) -> Result<BTreeSet<String>, String> {
        let mut bad = BTreeSet::new();
        for rel in nix_files(self.root) {
            if !under(&rel, self.built) || self.not_delivered.contains(&rel) {
                continue;
            }
            let bytes =
                fs::read(self.root.join(&rel)).map_err(|e| format!("cannot read {rel}: {e}"))?;
            let text = String::from_utf8_lossy(&bytes);
            let dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
            for (n, line) in numbered_lines(&text) {
                for lit in literals(strip_comment(&line)) {
                    let joined = if dir.is_empty() {
                        lit
                    } else {
                        format!("{dir}/{lit}")
                    };
                    let target = normpath(&joined);
                    if target.starts_with("..")
                        || under(&target, self.built)
                        || under(&target, self.not_delivered_targets)
                    {
                        continue;
                    }
                    if self.root.join(&target).exists() {
                        bad.insert(format!("{target} <- {rel}:{n}"));
                    }
                }
            }
        }
        Ok(bad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_follow_the_old_pattern() {
        assert_eq!(literals("a = ./x/y.sh; b = ../z;"), ["./x/y.sh", "../z"]);
        assert_eq!(literals("\"${../x}\""), ["../x"]);
        // not after a name character, `$`, `}`, a quote, `/` or `.`
        assert!(literals("a./x b$./x c}./x d\"./x e'./x f/./x g../x").is_empty());
        // the dot of `../` is not the start of a `./` literal
        assert_eq!(literals("../x"), ["../x"]);
        // the last character must not be `.` or `/`
        assert_eq!(literals("./x/ ./y. ./z.sh"), ["./x", "./y", "./z.sh"]);
        assert!(literals("./ ../ ./. ./..").is_empty());
    }

    #[test]
    fn comments_start_at_line_start_or_after_white_space() {
        assert_eq!(strip_comment("a = ./x; # ./y").trim_end(), "a = ./x;");
        assert_eq!(strip_comment("# ./y"), "");
        assert_eq!(strip_comment("a#b ./y"), "a#b ./y");
    }

    #[test]
    fn normpath_is_pythons() {
        assert_eq!(normpath("a/../b"), "b");
        assert_eq!(normpath("./a//b/./c"), "a/b/c");
        assert_eq!(normpath("../a"), "../a");
        assert_eq!(normpath("a/../../b"), "../b");
        assert_eq!(normpath("a/.."), ".");
    }

    #[test]
    fn under_matches_whole_components() {
        assert!(under("tools/queue/x", &["tools/queue"]));
        // as the old tool: a prefix with a trailing slash does not match the bare directory name
        assert!(!under("tools/queue", &["tools/queue/"]));
        assert!(under("tools/queue/x", &["tools/queue/"]));
        assert!(!under("tools/queue2", &["tools/queue"]));
    }
}
