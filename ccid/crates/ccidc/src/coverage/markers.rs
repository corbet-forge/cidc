//! Coverage exceptions written beside the code they are for (`docs/coverage.md`):
//!
//! ```text
//! // ccid:uncovered(native, wasm) <reason>
//! // ccid:uncovered(native; 3 lines) <reason>
//! // ccid:uncovered-arm(native; false; "a > 1") <reason>
//! ```
//!
//! A marker stands alone on its line and applies to the next line that is no comment. Comments are
//! read from the gaps between the Rust tokens, so text in a string or a macro body is never one.

use super::Target;
use proc_macro2::{Span, TokenStream, TokenTree};
use std::{ops::Range, str::FromStr};

/// What a marker excuses.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Excuse {
    /// The line it stands above.
    Line,
    /// This many emitted lines from there on.
    Lines(u64),
    /// The arm with this value of the branch that starts at this 1-based byte column.
    Arm { value: bool, column: u64 },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Marker {
    /// The line of the marker.
    pub at: u64,
    /// The line it applies to, and that line without its indentation.
    pub line: u64,
    pub source: String,
    pub targets: Vec<String>,
    pub excuse: Excuse,
    pub reason: String,
    /// The name of a `[coverage.evidence.<name>]` table.
    pub evidence: Option<String>,
}

/// The markers of one source file; `file` names it in the messages.
pub(crate) fn markers(file: &str, text: &str) -> Result<Vec<Marker>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !text.contains("ccid:") {
        return Ok(Vec::new());
    }
    let source = Source::read(file, text)?;
    let mut found = Vec::new();
    for comment in &source.comments {
        let body = &text[comment.clone()];
        let Some(inner) = source.marker(comment) else {
            continue;
        };
        let at = source.line_of(comment.start);
        let refuse = |message: &str| Err(format!("{file}:{at}: {message}"));
        if !body.starts_with("//") || body.starts_with("///") || body.starts_with("//!") {
            return refuse("a ccid marker is a plain `//` comment");
        }
        if !source.text_of(at)[..comment.start - source.start_of(at)]
            .trim()
            .is_empty()
        {
            return refuse("a ccid marker stands alone on its line");
        }
        let mut line = at + 1;
        while line <= source.lines() && source.only_comment(line) {
            line += 1;
        }
        if line > source.lines() || source.text_of(line).trim().is_empty() {
            return refuse("no line of code follows the marker");
        }
        match parse(inner.trim_end(), source.text_of(line)) {
            Ok((targets, excuse, reason, evidence)) => found.push(Marker {
                at,
                line,
                source: source.text_of(line).trim().to_owned(),
                targets,
                excuse,
                reason,
                evidence,
            }),
            Err(message) => return refuse(&message),
        }
    }
    Ok(found)
}

/// `text` without the lines of its markers; `None` where it has none or cannot be read.
pub(crate) fn without_markers(text: &str) -> Option<String> {
    if !text.contains("ccid:") {
        return None;
    }
    let source = Source::read("", text).ok()?;
    let lines: Vec<u64> = source
        .comments
        .iter()
        .filter(|comment| source.marker(comment).is_some())
        .map(|comment| source.line_of(comment.start))
        .filter(|line| !source.code[*line as usize - 1])
        .collect();
    let kept = text
        .split_inclusive('\n')
        .zip(1u64..)
        .filter(|(_, line)| !lines.contains(line))
        .map(|(row, _)| row)
        .collect();
    (!lines.is_empty()).then_some(kept)
}

type Parsed = (Vec<String>, Excuse, String, Option<String>);

/// One marker, from `ccid:` on; `bound` is the line it applies to.
fn parse(marker: &str, bound: &str) -> Result<Parsed, String> {
    let (arm, rest) = if let Some(rest) = marker.strip_prefix("ccid:uncovered-arm(") {
        (true, rest)
    } else if let Some(rest) = marker.strip_prefix("ccid:uncovered(") {
        (false, rest)
    } else {
        return Err(
            "unknown marker; there are `ccid:uncovered(...)` and `ccid:uncovered-arm(...)`"
                .to_owned(),
        );
    };
    let end = rest
        .find([';', ')'])
        .ok_or("the targets of the marker are not closed")?;
    let mut targets: Vec<String> = Vec::new();
    for name in rest[..end].split(',').map(str::trim) {
        if Target::from_str(name).is_err() {
            return Err(format!("unknown target `{name}`"));
        }
        if targets.iter().any(|known| known == name) {
            return Err(format!("target `{name}` twice"));
        }
        targets.push(name.to_owned());
    }
    let rest = &rest[end..];
    let (excuse, rest) = if arm {
        arm_of(rest, bound)?
    } else if let Some(rest) = rest.strip_prefix(';') {
        let (count, rest) = rest
            .split_once(')')
            .ok_or("the marker is not closed with `)`")?;
        let count = count
            .trim()
            .strip_suffix(" lines")
            .and_then(|number| number.parse::<u64>().ok())
            .filter(|number| *number > 0)
            .ok_or("after the targets comes `; <number> lines`")?;
        (Excuse::Lines(count), rest)
    } else {
        (Excuse::Line, &rest[1..])
    };
    if !rest.is_empty() && !rest.starts_with(' ') {
        return Err("a space separates the marker from its reason".to_owned());
    }
    let mut reason = rest.trim();
    let mut evidence = None;
    if let Some(start) = reason.find("[evidence:") {
        let name = reason[start + "[evidence:".len()..]
            .strip_suffix(']')
            .map(str::trim)
            .filter(|name| {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            })
            .ok_or("`[evidence: <name>]` ends the line, with a name of letters, digits, `.`, `_` and `-`")?;
        evidence = Some(name.to_owned());
        reason = reason[..start].trim_end();
    }
    if reason.is_empty() {
        return Err("the marker gives no reason".to_owned());
    }
    Ok((targets, excuse, reason.to_owned(), evidence))
}

/// `; <true|false>; "<text>")` and the rest after it.
fn arm_of<'a>(rest: &'a str, bound: &str) -> Result<(Excuse, &'a str), String> {
    const FORM: &str = "the arm is `(<targets>; <true|false>; \"<text of the condition>\")`";
    let rest = rest.strip_prefix(';').ok_or(FORM)?.trim_start();
    let (value, rest) = rest.split_once(';').ok_or(FORM)?;
    let value = match value.trim() {
        "true" => true,
        "false" => false,
        _ => return Err(FORM.to_owned()),
    };
    let rest = rest.trim_start().strip_prefix('"').ok_or(FORM)?;
    let mut condition = String::new();
    let mut characters = rest.char_indices();
    let after = loop {
        match characters.next().ok_or(FORM)? {
            (_, '\\') => condition.push(characters.next().ok_or(FORM)?.1),
            (index, '"') => break &rest[index + 1..],
            (_, c) => condition.push(c),
        }
    };
    let after = after.strip_prefix(')').ok_or(FORM)?;
    if condition.is_empty() {
        return Err(FORM.to_owned());
    }
    let mut places = bound
        .char_indices()
        .filter(|(index, _)| bound[*index..].starts_with(&condition));
    let Some((column, _)) = places.next() else {
        return Err(format!("`{condition}` is not on the line below"));
    };
    if places.next().is_some() {
        return Err(format!(
            "`{condition}` stands more than once on the line below; give a longer text"
        ));
    }
    let column = column as u64 + 1;
    Ok((Excuse::Arm { value, column }, after))
}

/// A file with the places of its comments and of its code.
struct Source<'a> {
    text: &'a str,
    /// The byte at which each line starts.
    starts: Vec<usize>,
    comments: Vec<Range<usize>>,
    /// The lines that hold code.
    code: Vec<bool>,
}

impl<'a> Source<'a> {
    fn read(file: &str, text: &'a str) -> Result<Self, String> {
        let starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(index, _)| index + 1))
            .collect();
        let stream = TokenStream::from_str(text)
            .map_err(|_| format!("{file}: not Rust tokens, so its markers cannot be read"))?;
        let mut source = Self {
            text,
            code: vec![false; starts.len()],
            starts,
            comments: Vec::new(),
        };
        let mut tokens = Vec::new();
        source.places(stream, &mut tokens);
        tokens.sort_by_key(|range| (range.start, range.end));
        let mut after = 0;
        for token in tokens {
            // A doc comment is a comment too, although the lexer makes an attribute of it.
            let text = &source.text[token.clone()];
            if text.starts_with("//") || text.starts_with("/*") {
                // Its attribute has several tokens with the same place: take it once.
                if source.comments.last() != Some(&token) {
                    source.gap(after..token.start);
                    source.comments.push(token.clone());
                    after = after.max(token.end);
                }
                continue;
            }
            source.gap(after..token.start);
            after = after.max(token.end);
            let (first, last) = (source.line_of(token.start), source.line_of(token.end - 1));
            for line in first..=last {
                source.code[line as usize - 1] = true;
            }
        }
        source.gap(after..source.text.len());
        Ok(source)
    }

    fn byte(&self, span: proc_macro2::LineColumn) -> usize {
        let start = self.starts[span.line - 1];
        self.text[start..]
            .char_indices()
            .nth(span.column)
            .map_or(self.text.len(), |(index, _)| start + index)
    }

    fn range(&self, span: Span) -> Range<usize> {
        self.byte(span.start())..self.byte(span.end())
    }

    fn places(&self, stream: TokenStream, out: &mut Vec<Range<usize>>) {
        for tree in stream {
            match tree {
                TokenTree::Group(group) => {
                    let whole = self.range(group.span());
                    if self.text[whole.clone()].starts_with('/') {
                        out.push(whole);
                        continue;
                    }
                    for span in [group.span_open(), group.span_close()] {
                        let range = self.range(span);
                        if !range.is_empty() {
                            out.push(range);
                        }
                    }
                    self.places(group.stream(), out);
                }
                token => out.push(self.range(token.span())),
            }
        }
    }

    /// The comments between two tokens: nothing else but space can stand there.
    fn gap(&mut self, gap: Range<usize>) {
        if gap.start >= gap.end {
            return;
        }
        let bytes = self.text.as_bytes();
        let mut at = gap.start;
        while at < gap.end {
            let rest = &self.text[at..gap.end];
            let length = if rest.starts_with("//") {
                rest.find('\n').unwrap_or(rest.len())
            } else if rest.starts_with("/*") {
                let (mut depth, mut end) = (0, at);
                while end < gap.end {
                    if bytes[end..].starts_with(b"/*") {
                        depth += 1;
                        end += 2;
                    } else if bytes[end..].starts_with(b"*/") {
                        depth -= 1;
                        end += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        end += 1;
                    }
                }
                end - at
            } else {
                at += rest.chars().next().map_or(1, char::len_utf8);
                continue;
            };
            self.comments.push(at..at + length);
            at += length;
        }
    }

    /// The text of a comment from `ccid:` on, where it starts with that.
    fn marker(&self, comment: &Range<usize>) -> Option<&'a str> {
        let inner = self.text[comment.clone()]
            .trim_start_matches(['/', '*', '!'])
            .trim_start();
        inner.starts_with("ccid:").then_some(inner)
    }

    fn lines(&self) -> u64 {
        self.starts.len() as u64
    }

    fn line_of(&self, byte: usize) -> u64 {
        self.starts.partition_point(|start| *start <= byte) as u64
    }

    fn start_of(&self, line: u64) -> usize {
        self.starts[line as usize - 1]
    }

    fn text_of(&self, line: u64) -> &'a str {
        let text = &self.text[self.start_of(line)..];
        text.split('\n').next().unwrap_or("").trim_end_matches('\r')
    }

    /// A line with a comment or a part of one, and no code.
    fn only_comment(&self, line: u64) -> bool {
        let start = self.start_of(line);
        let end = start + self.text_of(line).len();
        !self.code[line as usize - 1]
            && self
                .comments
                .iter()
                .any(|comment| comment.start < end && comment.end > start)
    }
}

#[cfg(test)]
mod tests;
