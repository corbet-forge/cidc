//! The lines of a source file that another configuration may compile differently: everything below a `cfg` or
//! `cfg_attr` attribute, and a line with `cfg!`. The native execution says nothing about them: rustc counts a field that
//! only `wasm32` has, inside a struct literal that runs natively, as run. In doubt a range reaches further.

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};

/// The ranges of such lines, first and last; `None` when the text is no Rust, and then every line is in doubt.
pub(super) fn ranges(text: &str) -> Option<Vec<(usize, usize)>> {
    let tokens: TokenStream = text.parse().ok()?;
    let mut found = Vec::new();
    walk(tokens, usize::MAX, &mut found);
    Some(found)
}

fn punct(token: Option<&TokenTree>, mark: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == mark)
}

fn walk(stream: TokenStream, group_end: usize, found: &mut Vec<(usize, usize)>) {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    for (index, token) in tokens.iter().enumerate() {
        let line = token.span().start().line;
        match token {
            TokenTree::Punct(hash) if hash.as_char() == '#' => {
                let inner = punct(tokens.get(index + 1), '!');
                let after = index + 1 + usize::from(inner);
                let Some(TokenTree::Group(attribute)) = tokens.get(after) else {
                    continue;
                };
                let conditional = attribute.delimiter() == Delimiter::Bracket
                    && matches!(attribute.stream().into_iter().next(), Some(TokenTree::Ident(name)) if name == "cfg" || name == "cfg_attr");
                if conditional {
                    let end = if inner {
                        group_end
                    } else {
                        extent(&tokens[after + 1..], attribute.span().end().line)
                    };
                    found.push((line, end));
                }
            }
            TokenTree::Ident(name) if name == "cfg" && punct(tokens.get(index + 1), '!') => {
                let end = tokens
                    .get(index + 2)
                    .map_or(line, |arguments| arguments.span().end().line);
                found.push((line, end));
            }
            TokenTree::Group(group) => walk(group.stream(), group.span().end().line, found),
            _ => {}
        }
    }
}

/// The last line of what an attribute stands on, given the tokens behind it.
fn extent(tokens: &[TokenTree], start: usize) -> usize {
    // An item ends with its body or its `;`: the commas of its generics and `where` clause are no end.
    let item = tokens
        .iter()
        .filter_map(|token| match token {
            TokenTree::Ident(word) => Some(word.to_string()),
            _ => None,
        })
        .find(|word| !["pub", "unsafe", "async", "const", "extern"].contains(&word.as_str()))
        .is_some_and(|word| {
            ["fn", "impl", "trait", "struct", "enum", "mod", "union"].contains(&word.as_str())
        });
    let mut last = start;
    let mut angles = 0u32;
    let mut joined = false;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Punct(mark) => match mark.as_char() {
                ';' => return mark.span().end().line,
                ',' if angles == 0 && !item => return last,
                '<' => angles += 1,
                // Not the `>` of `->` or `=>`.
                '>' if !joined => angles = angles.saturating_sub(1),
                _ => {}
            },
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                let goes_on = match tokens.get(index + 1) {
                    Some(TokenTree::Punct(next)) => !item && next.as_char() != '#',
                    Some(TokenTree::Ident(next)) => next == "else" || next == "as" || next == "if",
                    _ => false,
                };
                if !goes_on {
                    return group.span().end().line;
                }
            }
            _ => {}
        }
        joined = matches!(token, TokenTree::Punct(mark) if mark.spacing() == Spacing::Joint && matches!(mark.as_char(), '-' | '='));
        last = token.span().end().line;
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<usize> {
        let ranges = ranges(text).unwrap();
        (1..=text.lines().count())
            .filter(|line| ranges.iter().any(|(a, b)| (*a..=*b).contains(line)))
            .collect()
    }

    #[test]
    fn what_a_cfg_stands_on_is_named_and_nothing_beside_it() {
        // A field of a literal, an element inside a macro, a `cfg!`.
        let text = "fn f(x: u32) -> S {\n    S {\n        a: x\n            + 1,\n        #[cfg(target_arch = \"wasm32\")]\n        b: wasm_only(x),\n    }\n}\nfn g() {\n    vec![\n        1,\n        #[cfg(unix)]\n        two(),\n        3,\n    ];\n    let w = cfg!(windows);\n}\n";
        assert_eq!(lines(text), [5, 6, 12, 13, 16]);
        // An item with commas before its body, a match arm with a brace pattern, a block that goes on.
        let text = "#[cfg(unix)]\nimpl<A, B> T for S<A, B>\nwhere\n    A: C,\n    B: C,\n{\n}\nfn f() {\n    match x {\n        #[cfg(unix)]\n        S { a, .. } => {\n            a\n        }\n        _ => 0,\n    }\n    #[cfg(unix)]\n    let y = if a {\n        b\n    } else {\n        c\n    };\n    after();\n}\n";
        assert_eq!(
            lines(text),
            [1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 13, 16, 17, 18, 19, 20, 21]
        );
        // An inner attribute holds for all of what it stands in.
        assert_eq!(lines("#![cfg(unix)]\nfn f() {}\n"), [1, 2]);
        assert_eq!(ranges("fn f( {"), None);
    }
}
