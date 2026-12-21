//! secretfreeze: the encrypted stores of a repository are frozen: no NEW secret store file may appear.
//!
//! A secret store file is a tracked file named `*.enc` or `*.enc.<ext>`, named `*.sops.yaml` or
//! `*.sops.yml` (the rules file `.sops.yaml` itself is not one), or holding a `SealedSecret`
//! (`kind: SealedSecret`, in YAML or JSON). Values belong in a secrets repository; Kubernetes
//! reads them through OpenBao. The files that already existed when the stores were frozen stay
//! listed in a grandfather list of file names only. The list only shrinks.
//!
//! The pure helpers here parse grandfather lists, match secret-store file names, match
//! `SealedSecret` content lines, and match the generated prefix. The driver lives in
//! `main.rs` and calls `git` for tracked files and history, exactly as
//! `check-secret-freeze.sh` does. This crate uses only `std`.
//!
//! The generated prefix is an extended regular expression (ERE) and the shell uses
//! `grep -qE`, which is an *unanchored* search: a match anywhere in the string counts, and
//! `^`/`$` in the pattern anchor explicitly. [`ere_search`] implements that search for the
//! subset documented there.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The trailing whitespace `sed 's/[[:space:]]*$//'` removes in the C locale: space, tab, VT,
/// FF, CR (LF is the line terminator, so it never appears inside a line).
pub fn trim_trailing_space(s: &str) -> &str {
    s.trim_end_matches([' ', '\t', '\x0b', '\x0c', '\r'])
}

/// Parse grandfather-list `text` exactly as the shell `entries` function does: for every line,
/// strip from the first `#` to end of line (`s/#.*//`), trim trailing `[[:space:]]`, drop the
/// line if now empty (`/^$/d`). The result is byte-sorted and de-duplicated
/// (`LC_ALL=C sort -u`); `BTreeSet` over `String` orders by bytes, which is the same order.
pub fn parse_list_text(text: &str) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    for line in text.split('\n') {
        let before_comment = match line.find('#') {
            Some(i) => &line[..i],
            None => line,
        };
        let trimmed = trim_trailing_space(before_comment);
        if !trimmed.is_empty() {
            out.insert(trimmed.to_string());
        }
    }
    out
}

/// Parse raw list bytes. The shell pipeline is byte-oriented (`sed`, `sort`); decoding is
/// lossy so that a path that is not valid UTF-8 still compares by its decoded bytes.
pub fn parse_list_bytes(bytes: &[u8]) -> BTreeSet<String> {
    parse_list_text(&String::from_utf8_lossy(bytes))
}

/// The basename of `path` (everything after the last `/`), or the whole string.
pub fn basename(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

/// Whether `path` is a secret store file by name, matching the shell
/// `grep -E '\.enc$|\.enc\.[^/]+$|(^|/)[^/]+\.sops\.ya?ml$'` followed by
/// `grep -vE '(^|/)\.sops\.ya?ml$'`.
pub fn is_secret_store_name(path: &str) -> bool {
    if is_enc_name(path) {
        return true;
    }
    let base = basename(path);
    // `[^/]+\.sops\.ya?ml$` against the basename: a non-empty stem before `.sops.yaml`/`.sops.yml`.
    (base.ends_with(".sops.yaml") && base.len() > ".sops.yaml".len())
        || (base.ends_with(".sops.yml") && base.len() > ".sops.yml".len())
}

/// `*.enc` or `*.enc.<ext>` where `<ext>` is non-empty and contains no `/`. The shell pattern
/// `\.enc\.[^/]+$` requires at least one non-`/` character after `.enc.` and none after it that
/// is a `/`, so `a.enc.` alone does not match, and `a.enc.b/c` does not match either.
pub fn is_enc_name(path: &str) -> bool {
    if path.ends_with(".enc") {
        return true;
    }
    let bytes = path.as_bytes();
    let mut i = 0;
    while i + 5 <= path.len() {
        if &bytes[i..i + 5] == b".enc." {
            let rest = &path[i + 5..];
            if !rest.is_empty() && !rest.contains('/') {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_space_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// One `kind: SealedSecret` YAML/JSON line, matching exactly the two `git grep -IE` patterns:
/// `^[[:space:]]*(-[[:space:]]+)?kind:[[:space:]]*["']?SealedSecret["']?[[:space:]]*(#.*)?$`
/// and `"kind"[[:space:]]*:[[:space:]]*"SealedSecret"`. Lines are split on `\n` by the caller.
pub fn line_is_sealed_secret(line: &str) -> bool {
    let b = line.as_bytes();
    let mut i = 0usize;
    while i < b.len() && is_space_byte(b[i]) {
        i += 1;
    }
    // Optional `-` list marker: `-[[:space:]]+`. Only consumed when `-` is followed by
    // whitespace; a `-kind:` line does not match (after the marker `kind` is expected at the
    // position the pattern then requires).
    if i < b.len() && b[i] == b'-' {
        let mut j = i + 1;
        let mut spaces = 0usize;
        while j < b.len() && is_space_byte(b[j]) {
            j += 1;
            spaces += 1;
        }
        if spaces > 0 {
            i = j;
        }
    }
    yaml_sealed_at(b, i) || json_sealed_in(b)
}

fn yaml_sealed_at(b: &[u8], mut i: usize) -> bool {
    if !b[i..].starts_with(b"kind:") {
        return false;
    }
    i += 5;
    while i < b.len() && is_space_byte(b[i]) {
        i += 1;
    }
    if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
        i += 1;
    }
    if !b[i..].starts_with(b"SealedSecret") {
        return false;
    }
    i += "SealedSecret".len();
    if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
        i += 1;
    }
    while i < b.len() && is_space_byte(b[i]) {
        i += 1;
    }
    // `( #.* )? $`: either end of line, or a `#` running to end of line.
    i == b.len() || b[i] == b'#'
}

fn json_sealed_in(b: &[u8]) -> bool {
    // `"kind"[[:space:]]*:[[:space:]]*"SealedSecret"` anywhere in the line.
    let mut start = 0usize;
    while let Some(rel) = find_subslice(&b[start..], b"\"kind\"") {
        let mut i = start + rel + 6;
        while i < b.len() && is_space_byte(b[i]) {
            i += 1;
        }
        if i < b.len() && b[i] == b':' {
            i += 1;
            while i < b.len() && is_space_byte(b[i]) {
                i += 1;
            }
            if b[i..].starts_with(b"\"SealedSecret\"") {
                return true;
            }
        }
        start += rel + 1;
    }
    false
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Whether any line of `text` is a `SealedSecret` line.
pub fn content_is_sealed_secret(text: &str) -> bool {
    text.split('\n').any(line_is_sealed_secret)
}

/// The set difference `a - b` in byte order (the shell's `comm -23`).
pub fn diff_minus(a: &BTreeSet<String>, b: &BTreeSet<String>) -> Vec<String> {
    a.difference(b).cloned().collect()
}

/// The set difference `b - a` in byte order (the shell's `comm -13`).
pub fn diff_b_minus_a(a: &BTreeSet<String>, b: &BTreeSet<String>) -> Vec<String> {
    b.difference(a).cloned().collect()
}

// ---------------------------------------------------------------------------
// ERE search (unanchored).
//
// The shell runs `grep -qE "$generated" <<<"$f"` per stale entry: an extended regular
// expression, unanchored (a match anywhere in the string counts; `^...$` in the pattern
// anchor explicitly). This module implements that search for the following subset, which
// covers generated-prefix patterns such as `^generated/`, `^gitops/rendered/` and plain
// prefixes:
//
//   * literal characters (any character except `. ^ $ * + ? ( ) [ ] { } | \`),
//   * `.` matches any single character except a newline,
//   * `^` at the start of the pattern or of an alternation branch anchors at the start of
//     the string; elsewhere it is a literal `^` (POSIX leaves it undefined there),
//   * `$` at the end of the pattern or before `)`/`|` anchors at the end; elsewhere literal,
//   * `[...]` classes with ranges, negation `[^...]`, a literal `]` first, `-` literal at
//     either end, and POSIX classes `[:alnum:] [:alpha:] [:blank:] [:cntrl:] [:digit:]
//     [:graph:] [:lower:] [:print:] [:punct:] [:space:] [:upper:] [:xdigit:]`,
//   * `*`, `+`, `?` and `{m}`, `{m,}`, `{m,n}` interval quantifiers (also `\{m,n\}`) on the
//     preceding atom,
//   * `(...)` groups and `|` alternation,
//   * `\x` quotes a special character literally; GNU extensions `\<`, `\>`, `\b`, `\B`,
//     `\w`, `\W`, `\s`, `\S` keep their GNU meaning (`\w` word char, `\s` whitespace).
//
// An invalid pattern (unbalanced `(`/`[`, trailing `\`, a quantifier with no atom, a bad
// interval) never matches. In the shell such a pattern makes `grep -qE` exit 2, so the `if`
// is false and the stale entry fails; never matching reproduces that outcome on this branch.
//
// Matching computes, for each node, the set of end positions reachable from a start position
// (a small NFA simulation over position sets), so repetitions terminate by fixpoint and no
// input can make it loop forever.

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Empty,
    Char(char),
    Any,
    Class(Class),
    Start,
    End,
    WordBoundary(bool),
    WordStart,
    WordEnd,
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>),
}

#[derive(Debug, Clone, PartialEq)]
struct Class {
    negated: bool,
    ranges: Vec<(char, char)>,
    singles: Vec<char>,
    posix: Vec<PosixClass>,
}

impl Class {
    fn test(&self, c: char) -> bool {
        let inside = self.singles.contains(&c)
            || self.ranges.iter().any(|(lo, hi)| *lo <= c && c <= *hi)
            || self.posix.iter().any(|p| p.test(c));
        inside != self.negated
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PosixClass {
    Alnum,
    Alpha,
    Blank,
    Cntrl,
    Digit,
    Graph,
    Lower,
    Print,
    Punct,
    Space,
    Upper,
    Xdigit,
}

impl PosixClass {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "alnum" => Self::Alnum,
            "alpha" => Self::Alpha,
            "blank" => Self::Blank,
            "cntrl" => Self::Cntrl,
            "digit" => Self::Digit,
            "graph" => Self::Graph,
            "lower" => Self::Lower,
            "print" => Self::Print,
            "punct" => Self::Punct,
            "space" => Self::Space,
            "upper" => Self::Upper,
            "xdigit" => Self::Xdigit,
            _ => return None,
        })
    }
    fn test(self, c: char) -> bool {
        match self {
            Self::Alnum => c.is_ascii_alphanumeric(),
            Self::Alpha => c.is_ascii_alphabetic(),
            Self::Blank => c == ' ' || c == '\t',
            Self::Cntrl => c.is_ascii_control(),
            Self::Digit => c.is_ascii_digit(),
            Self::Graph => c.is_ascii_graphic(),
            Self::Lower => c.is_ascii_lowercase(),
            Self::Print => (0x20..=0x7e).contains(&(c as u32)),
            Self::Punct => c.is_ascii_punctuation(),
            Self::Space => matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r'),
            Self::Upper => c.is_ascii_uppercase(),
            Self::Xdigit => c.is_ascii_hexdigit(),
        }
    }
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn word_class(negated: bool) -> Class {
    let mut cl = Class {
        negated,
        ranges: vec![('a', 'z'), ('A', 'Z'), ('0', '9')],
        singles: vec!['_'],
        posix: Vec::new(),
    };
    cl.negated = negated;
    cl
}

fn space_class(negated: bool) -> Class {
    Class {
        negated,
        ranges: Vec::new(),
        singles: vec![' ', '\t', '\n', '\x0b', '\x0c', '\r'],
        posix: Vec::new(),
    }
}

/// Whether `text` matches the extended regular expression `pattern` (unanchored search).
/// An empty pattern never matches; the caller treats empty as "no generated prefix", exactly
/// as the shell's `[ -n "$generated" ]` guard does. An invalid pattern never matches (see the
/// module notes above).
pub fn ere_search(pattern: &str, text: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    let Some(ast) = compile_ere(pattern) else {
        return false;
    };
    let chars: Vec<char> = text.chars().collect();
    for start in 0..=chars.len() {
        if !ends(&ast, &chars, start).is_empty() {
            return true;
        }
    }
    false
}

/// Whether `text` matches the generated-prefix ERE `pattern`. Kept as the named entry point
/// for the stale-entry branch.
pub fn matches_generated_prefix(pattern: &str, text: &str) -> bool {
    ere_search(pattern, text)
}

fn ends(node: &Node, text: &[char], pos: usize) -> BTreeSet<usize> {
    match node {
        Node::Empty => BTreeSet::from([pos]),
        Node::Char(c) => {
            if pos < text.len() && text[pos] == *c {
                BTreeSet::from([pos + 1])
            } else {
                BTreeSet::new()
            }
        }
        Node::Any => {
            if pos < text.len() && text[pos] != '\n' {
                BTreeSet::from([pos + 1])
            } else {
                BTreeSet::new()
            }
        }
        Node::Class(class) => {
            if pos < text.len() && class.test(text[pos]) {
                BTreeSet::from([pos + 1])
            } else {
                BTreeSet::new()
            }
        }
        Node::Start => {
            if pos == 0 {
                BTreeSet::from([pos])
            } else {
                BTreeSet::new()
            }
        }
        Node::End => {
            if pos == text.len() {
                BTreeSet::from([pos])
            } else {
                BTreeSet::new()
            }
        }
        Node::WordBoundary(want) => {
            let before = pos > 0 && is_word_char(text[pos - 1]);
            let after = pos < text.len() && is_word_char(text[pos]);
            if (before != after) == *want {
                BTreeSet::from([pos])
            } else {
                BTreeSet::new()
            }
        }
        Node::WordStart => {
            let before = pos > 0 && is_word_char(text[pos - 1]);
            let after = pos < text.len() && is_word_char(text[pos]);
            if !before && after {
                BTreeSet::from([pos])
            } else {
                BTreeSet::new()
            }
        }
        Node::WordEnd => {
            let before = pos > 0 && is_word_char(text[pos - 1]);
            let after = pos < text.len() && is_word_char(text[pos]);
            if before && !after {
                BTreeSet::from([pos])
            } else {
                BTreeSet::new()
            }
        }
        Node::Concat(nodes) => {
            let mut current = BTreeSet::from([pos]);
            for node in nodes {
                let mut next = BTreeSet::new();
                for p in &current {
                    next.extend(ends(node, text, *p));
                }
                current = next;
                if current.is_empty() {
                    break;
                }
            }
            current
        }
        Node::Alt(branches) => {
            let mut out = BTreeSet::new();
            for branch in branches {
                out.extend(ends(branch, text, pos));
            }
            out
        }
        Node::Repeat(body, min, max) => repeat_ends(body, *min, *max, text, pos),
    }
}

fn repeat_ends(
    body: &Node,
    min: u32,
    max: Option<u32>,
    text: &[char],
    pos: usize,
) -> BTreeSet<usize> {
    let mut result = BTreeSet::new();
    let mut current = BTreeSet::from([pos]);
    let mut count: u32 = 0;
    loop {
        if count >= min {
            result.extend(current.iter().copied());
        }
        let over_max = max.is_some_and(|m| count >= m);
        if over_max || current.is_empty() {
            break;
        }
        let mut next = BTreeSet::new();
        for p in &current {
            next.extend(ends(body, text, *p));
        }
        count += 1;
        if next == current {
            // Fixpoint: every further repetition reaches the same positions, so a count in
            // [min, max] exists with this set iff some count >= the current one is allowed.
            if max.is_none_or(|m| count <= m) && max.is_none_or(|m| m >= min) {
                result.extend(next.iter().copied());
            }
            break;
        }
        current = next;
        if count > (text.len() as u32 + 2) && max.is_none() {
            // Positions are bounded by text.len()+1 and the set changed every round while
            // growing/shrinking; a translating body (e.g. `.`) empties out within len+1
            // rounds, so this is only a safety stop that cannot trigger on a live set
            // larger than the text.
            if count >= min {
                result.extend(current.iter().copied());
            }
            break;
        }
    }
    result
}

struct EreParser {
    chars: Vec<char>,
    pos: usize,
}

fn compile_ere(pattern: &str) -> Option<Node> {
    let mut p = EreParser {
        chars: pattern.chars().collect(),
        pos: 0,
    };
    let node = p.parse_alt()?;
    if p.pos != p.chars.len() {
        return None;
    }
    Some(node)
}

impl EreParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn peek_at(&self, off: usize) -> Option<char> {
        self.chars.get(self.pos + off).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_alt(&mut self) -> Option<Node> {
        let mut branches = vec![self.parse_concat()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_concat()?);
        }
        if branches.len() == 1 {
            branches.pop().map(Some).unwrap_or(Some(Node::Empty))
        } else {
            Some(Node::Alt(branches))
        }
    }

    fn parse_concat(&mut self) -> Option<Node> {
        let mut nodes: Vec<Node> = Vec::new();
        let at_branch_start = nodes.is_empty();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            // `$` is an anchor only at the end of the pattern or before `)` / `|`.
            if c == '$' {
                let after = self.peek_at(1);
                if after.is_none() || after == Some(')') || after == Some('|') {
                    self.pos += 1;
                    nodes.push(Node::End);
                    continue;
                }
            }
            let atom = self.parse_atom(at_branch_start && nodes.is_empty())?;
            nodes.push(self.parse_quantifiers(atom)?);
        }
        Some(match nodes.len() {
            0 => Node::Empty,
            1 => nodes.pop().unwrap_or(Node::Empty),
            _ => Node::Concat(nodes),
        })
    }

    fn parse_quantifiers(&mut self, mut atom: Node) -> Option<Node> {
        loop {
            match self.peek() {
                None => break,
                Some('*') => {
                    self.pos += 1;
                    atom = Node::Repeat(Box::new(atom), 0, None);
                }
                Some('+') => {
                    self.pos += 1;
                    atom = Node::Repeat(Box::new(atom), 1, None);
                }
                Some('?') => {
                    self.pos += 1;
                    atom = Node::Repeat(Box::new(atom), 0, Some(1));
                }
                Some('{') => {
                    // Bare interval; a `{` that does not start a valid interval is literal in
                    // GNU grep — but here it followed an atom, so treat a malformed one as
                    // ending the quantifier run (the `{` is then read as a literal atom).
                    match self.try_interval(false) {
                        Some((min, max)) => atom = Node::Repeat(Box::new(atom), min, max),
                        None => break,
                    }
                }
                Some('\\') if self.peek_at(1) == Some('{') => {
                    let (min, max) = self.try_interval(true)?;
                    atom = Node::Repeat(Box::new(atom), min, max);
                }
                Some(_) => break,
            }
        }
        Some(atom)
    }

    /// Parse `{m}`, `{m,}`, `{m,n}` (bare) or `\{...\}` (backslashed). On a malformed bare
    /// interval returns `None` without consuming; on a malformed backslashed interval the
    /// pattern is invalid (`None` in the caller, which distinguishes via `escaped`).
    fn try_interval(&mut self, escaped: bool) -> Option<(u32, Option<u32>)> {
        let save = self.pos;
        if escaped {
            self.pos += 1; // consume '\'
        }
        if self.peek() != Some('{') {
            self.pos = save;
            return None;
        }
        self.pos += 1;
        let mut digits = String::new();
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            digits.push(self.bump().unwrap_or('0'));
        }
        if digits.is_empty() {
            self.pos = save;
            return if escaped { self.invalid() } else { None };
        }
        let min: u32 = digits.parse().ok()?;
        let max = if self.peek() == Some(',') {
            self.pos += 1;
            let mut hi = String::new();
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                hi.push(self.bump().unwrap_or('0'));
            }
            if hi.is_empty() {
                None
            } else {
                Some(hi.parse().ok()?)
            }
        } else {
            Some(min)
        };
        let close_ok = if escaped {
            self.peek() == Some('\\') && self.peek_at(1) == Some('}')
        } else {
            self.peek() == Some('}')
        };
        if !close_ok {
            self.pos = save;
            return if escaped { self.invalid() } else { None };
        }
        self.pos += if escaped { 2 } else { 1 };
        if max.is_some_and(|m| m < min) {
            // GNU grep rejects `{n,m}` with n>m.
            return self.invalid();
        }
        Some((min, max))
    }

    fn invalid(&mut self) -> Option<(u32, Option<u32>)> {
        // Marker: force the caller parse to fail by consuming to a state that cannot succeed.
        // We achieve it by returning a sentinel through `try_interval`'s caller-visible path:
        // set pos past the end so parse_concat ends and compile_ere's length check fails.
        self.pos = self.chars.len() + 1;
        None
    }

    fn parse_atom(&mut self, branch_start: bool) -> Option<Node> {
        let c = self.bump()?;
        Some(match c {
            '.' => Node::Any,
            '^' if branch_start => Node::Start,
            '(' => {
                let inner = self.parse_alt()?;
                if self.bump() != Some(')') {
                    return None;
                }
                inner
            }
            '[' => self.parse_class()?,
            '*' | '+' | '?' => return None, // quantifier with no atom: invalid in GNU ERE
            '\\' => self.parse_escape()?,
            other => Node::Char(other),
        })
    }

    fn parse_escape(&mut self) -> Option<Node> {
        let c = self.bump()?;
        Some(match c {
            '<' => Node::WordStart,
            '>' => Node::WordEnd,
            'b' => Node::WordBoundary(true),
            'B' => Node::WordBoundary(false),
            'w' => Node::Class(word_class(false)),
            'W' => Node::Class(word_class(true)),
            's' => Node::Class(space_class(false)),
            'S' => Node::Class(space_class(true)),
            'n' => Node::Char('\n'),
            't' => Node::Char('\t'),
            'r' => Node::Char('\r'),
            other => Node::Char(other),
        })
    }

    fn parse_class(&mut self) -> Option<Node> {
        let mut negated = false;
        if self.peek() == Some('^') {
            negated = true;
            self.pos += 1;
        }
        let mut ranges: Vec<(char, char)> = Vec::new();
        let mut singles: Vec<char> = Vec::new();
        let mut posix: Vec<PosixClass> = Vec::new();
        let mut first = true;
        loop {
            let c = self.peek()?;
            if c == ']' && !first {
                self.pos += 1;
                break;
            }
            first = false;
            // POSIX class [:name:]
            if c == '[' && self.peek_at(1) == Some(':') {
                let mut j = self.pos + 2;
                let mut name = String::new();
                while j < self.chars.len()
                    && !(self.chars[j] == ':' && self.chars.get(j + 1) == Some(&']'))
                {
                    name.push(self.chars[j]);
                    j += 1;
                }
                if j + 1 >= self.chars.len() {
                    return None;
                }
                let class = PosixClass::from_name(&name)?;
                posix.push(class);
                self.pos = j + 2;
                continue;
            }
            let lo = if c == '\\' {
                self.pos += 1;
                match self.bump()? {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    other => other,
                }
            } else {
                self.bump()?
            };
            // Range, unless `-` is last before `]`.
            if self.peek() == Some('-') && self.peek_at(1).is_some_and(|n| n != ']') {
                self.pos += 1;
                let hc = self.bump()?;
                let hi = if hc == '\\' {
                    match self.bump()? {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        other => other,
                    }
                } else {
                    hc
                };
                if hi < lo {
                    return None;
                }
                ranges.push((lo, hi));
            } else {
                singles.push(lo);
            }
        }
        Some(Node::Class(Class {
            negated,
            ranges,
            singles,
            posix,
        }))
    }
}

// ---------------------------------------------------------------------------
// git driver helpers (used by main.rs). Stderr is inherited, as the shell's git calls
// inherit it, except where the shell discards it with `2>/dev/null`.

/// Run `git` in `root` with `args`, capturing stdout. On exit 0 returns stdout bytes; on
/// failure returns the git exit code (128 when git cannot be run at all).
pub fn git_output(root: &Path, args: &[&str]) -> Result<Vec<u8>, i32> {
    match Command::new("git")
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
    {
        Ok(out) if out.status.success() => Ok(out.stdout),
        Ok(out) => Err(out.status.code().unwrap_or(128)),
        Err(_) => Err(128),
    }
}

/// Run `git` in `root`, capturing stdout with stderr discarded (for probes whose failure is
/// expected, e.g. `git cat-file -e`). `Some(bytes)` only on exit 0.
pub fn git_output_quiet(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    match Command::new("git")
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Some(out.stdout),
        _ => None,
    }
}

/// Tracked files of the repository at `root` (`git ls-files -z`), split on NUL. Each name is
/// decoded lossily (the shell pipeline is byte based; paths in practice are UTF-8).
pub fn tracked_files(root: &Path) -> Result<Vec<String>, i32> {
    let out = git_output(root, &["ls-files", "-z"])?;
    let mut files = Vec::new();
    for part in out.split(|b| *b == 0) {
        if part.is_empty() {
            continue;
        }
        files.push(String::from_utf8_lossy(part).into_owned());
    }
    Ok(files)
}

/// Files whose content holds a `SealedSecret` line, via the exact `git grep` patterns the
/// shell uses, so binary-file skipping and line semantics stay identical. Exit 0 = matches,
/// exit 1 = no matches (empty set), any other exit is an error code.
pub fn sealed_secret_files(root: &Path) -> Result<BTreeSet<String>, i32> {
    let out = Command::new("git")
        .current_dir(root)
        .args([
            "grep",
            "-lIE",
            "-e",
            "^[[:space:]]*(-[[:space:]]+)?kind:[[:space:]]*[\"']?SealedSecret[\"']?[[:space:]]*(#.*)?$",
            "-e",
            "\"kind\"[[:space:]]*:[[:space:]]*\"SealedSecret\"",
            "--",
            ".",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output();
    match out {
        Ok(o) if o.status.success() => Ok(parse_file_lines(&o.stdout)),
        Ok(o) if o.status.code() == Some(1) => Ok(BTreeSet::new()),
        Ok(o) => Err(o.status.code().unwrap_or(128)),
        Err(_) => Err(128),
    }
}

fn parse_file_lines(bytes: &[u8]) -> BTreeSet<String> {
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// `git rev-parse --show-toplevel` run in `dir` (the shell's default root). On failure the
/// git exit code is returned; the driver exits with it without further output, as the shell
/// does under `set -e`.
pub fn git_toplevel(dir: &Path) -> Result<PathBuf, i32> {
    let out = git_output(dir, &["rev-parse", "--show-toplevel"])?;
    let text = String::from_utf8_lossy(&out);
    let first = text.lines().next().unwrap_or("");
    Ok(PathBuf::from(first))
}

/// `git cat-file -e <spec>` succeeds (stderr discarded, as in the shell).
pub fn git_exists(root: &Path, spec: &str) -> bool {
    git_output_quiet(root, &["cat-file", "-e", spec]).is_some()
}

/// `git show <spec>` bytes, if the object exists (stderr discarded, as in the shell probes).
pub fn git_show(root: &Path, spec: &str) -> Option<Vec<u8>> {
    git_output_quiet(root, &["show", spec])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_parsing() {
        let text = "# header\na/x.sops.yaml  \n\nb/s.yaml # comment\nc.enc\t\nd.enc # \n";
        let got: Vec<String> = parse_list_text(text).into_iter().collect();
        assert_eq!(got, vec!["a/x.sops.yaml", "b/s.yaml", "c.enc", "d.enc"]);
    }

    #[test]
    fn list_parsing_keeps_leading_space_and_strips_at_hash() {
        // sed strips the comment then only trailing whitespace; leading space stays.
        let got = parse_list_text(" a.enc\nb#c.enc\n");
        assert!(got.contains(" a.enc"));
        assert!(got.contains("b"));
    }

    #[test]
    fn names() {
        assert!(is_secret_store_name("a.enc"));
        assert!(is_secret_store_name("k.enc.yaml"));
        assert!(!is_secret_store_name("a.enc."));
        assert!(!is_secret_store_name("a.enc.b/c"));
        assert!(is_secret_store_name("a/x.sops.yaml"));
        assert!(is_secret_store_name("a/x.sops.yml"));
        assert!(!is_secret_store_name(".sops.yaml"));
        assert!(!is_secret_store_name("a/.sops.yml"));
        assert!(!is_secret_store_name("a/xsops.yaml"));
        assert!(!is_secret_store_name("b/s.yaml"));
    }

    #[test]
    fn sealed_lines() {
        assert!(line_is_sealed_secret("kind: SealedSecret"));
        assert!(line_is_sealed_secret("  kind: SealedSecret"));
        assert!(line_is_sealed_secret("- kind: SealedSecret"));
        assert!(line_is_sealed_secret("  - kind: SealedSecret"));
        assert!(line_is_sealed_secret("kind: 'SealedSecret'"));
        assert!(line_is_sealed_secret("kind: \"SealedSecret\" # note"));
        assert!(line_is_sealed_secret("{\"kind\": \"SealedSecret\"}"));
        assert!(!line_is_sealed_secret("kind: Secret"));
        assert!(!line_is_sealed_secret("kind: SealedSecretX"));
        assert!(!line_is_sealed_secret("-kind: SealedSecret"));
        assert!(!line_is_sealed_secret("xkind: SealedSecret"));
        assert!(content_is_sealed_secret("a\nkind: SealedSecret\nb"));
        assert!(!content_is_sealed_secret("a\nkind: Secret\n"));
    }

    #[test]
    fn generated_prefix_search() {
        assert!(ere_search("^generated/", "generated/x/s.yaml"));
        assert!(!ere_search("^generated/", "a/generated/x"));
        assert!(ere_search("generated/", "a/generated/x"));
        assert!(ere_search("^gitops/rendered/", "gitops/rendered/a/b.yaml"));
        assert!(ere_search("gen.*ed/", "generated/x"));
        assert!(ere_search("^a[0-9]+/", "a42/x"));
        assert!(!ere_search("^a[0-9]+/", "ab/x"));
        assert!(ere_search("x$", "a/x"));
        assert!(!ere_search("x$", "x/y"));
        assert!(ere_search("(foo|bar)/", "z/bar/q"));
        assert!(ere_search("^ab{2,3}c", "abbc"));
        assert!(!ere_search("^ab{2,3}c", "abc"));
        assert!(ere_search("^[^/]+\\.sops\\.ya?ml$", "x.sops.yml"));
        assert!(!ere_search("^[^/]+\\.sops\\.ya?ml$", "x.sops.yaml.bak"));
        assert!(!ere_search("", "anything"));
        assert!(!ere_search("(", "anything"));
        assert!(!ere_search("*a", "anything"));
        assert!(ere_search("\\bfoo\\b", "a foo b"));
    }
}
