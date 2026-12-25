use super::*;
use std::io::Write;
use std::process::{Command, Stdio};

fn one(text: &str) -> Marker {
    let mut found = markers("a.rs", text).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    found.pop().unwrap()
}

#[test]
fn a_marker_applies_to_the_next_line_that_is_no_comment() {
    let marker = one(
        "fn f() {\n    // ccid:uncovered(native, wasm) no such host [evidence: hosts.1]\n    // And a remark.\n    /* and\n       another */\n    g();\n}\n",
    );
    assert_eq!((marker.at, marker.line), (2, 6));
    assert_eq!(marker.source, "g();");
    assert_eq!(marker.targets, ["native", "wasm"]);
    assert_eq!(marker.excuse, Excuse::Line);
    assert_eq!(marker.reason, "no such host");
    assert_eq!(marker.evidence.as_deref(), Some("hosts.1"));
    let marker = one("// ccid:uncovered(native; 3 lines) why\nfn f() {\n}\n");
    assert_eq!(marker.excuse, Excuse::Lines(3));
}

#[test]
fn an_arm_is_found_by_its_text() {
    let marker = one(
        "fn f() {\n    // ccid:uncovered-arm(native; false; \"b > 1\") why\n    if a > 1 && b > 1 {}\n}\n",
    );
    assert_eq!(
        marker.excuse,
        Excuse::Arm {
            value: false,
            column: 17
        }
    );
    // Quotes in the condition are escaped; the column counts bytes.
    let marker =
        one("// ccid:uncovered-arm(wasm; true; \"s == \\\"x\\\"\") why\nif /*ü*/ s == \"x\" {}\n");
    assert_eq!(
        marker.excuse,
        Excuse::Arm {
            value: true,
            column: 11
        }
    );
}

#[test]
fn a_marker_that_cannot_be_read_is_refused() {
    for (text, message) in [
        ("// ccid:uncovered(native)\nf();\n", "no reason"),
        (
            "// ccid:uncovered(native) [evidence: x]\nf();\n",
            "no reason",
        ),
        (
            "// ccid:uncovered(linux) why\nf();\n",
            "unknown target `linux`",
        ),
        ("// ccid:uncovered(native, native) why\nf();\n", "twice"),
        ("// ccid:uncoverd(native) why\nf();\n", "unknown marker"),
        ("// ccid:uncovered native why\nf();\n", "unknown marker"),
        ("// ccid:uncovered(native)why\nf();\n", "a space"),
        ("// ccid:uncovered(native; 0 lines) why\nf();\n", "lines"),
        ("// ccid:uncovered(native; three) why\nf();\n", "lines"),
        (
            "// ccid:uncovered(native) why [evidence: a b]\nf();\n",
            "ends the line",
        ),
        (
            "// ccid:uncovered(native) why [evidence: a] more\nf();\n",
            "ends the line",
        ),
        (
            "// ccid:uncovered-arm(native; maybe; \"a\") why\nif a {}\n",
            "the arm is",
        ),
        (
            "// ccid:uncovered-arm(native; true; \"b\") why\nif a {}\n",
            "not on the line below",
        ),
        (
            "// ccid:uncovered-arm(native; true; \"a\") why\nif a && a {}\n",
            "more than once",
        ),
        (
            "f(); // ccid:uncovered(native) why\ng();\n",
            "alone on its line",
        ),
        ("/* ccid:uncovered(native) why */\nf();\n", "plain `//`"),
        ("/// ccid:uncovered(native) why\nfn f() {}\n", "plain `//`"),
        ("// ccid:uncovered(native) why\n\nf();\n", "no line of code"),
        (
            "fn f() {}\n// ccid:uncovered(native) why\n",
            "no line of code",
        ),
        (
            "// ccid:uncovered(native) why\nfn f() { \"\n",
            "not Rust tokens",
        ),
    ] {
        let error = markers("a.rs", text).unwrap_err();
        assert!(error.contains(message), "{text:?}: {error}");
        assert!(error.starts_with("a.rs"), "{error}");
    }
}

#[test]
fn text_in_a_string_or_a_macro_body_is_no_marker() {
    for text in [
        "const A: &str = \"\n// ccid:uncovered(native) why\n\";\n",
        "const A: &str = r#\"// ccid:nonsense\"#;\n",
        "m! { \"// ccid:uncovered(native)\" }\n",
        "fn f() { let a = '\"'; let b = \"// ccid:uncovered(x)\"; }\n",
        "#[doc = \"ccid:uncovered\"]\nfn f() {}\n",
    ] {
        assert_eq!(markers("a.rs", text), Ok(Vec::new()), "{text:?}");
    }
    // A comment inside a macro body is a comment.
    let marker = one("m! {\n    // ccid:uncovered(native) why\n    f()\n}\n");
    assert_eq!(marker.line, 3);
}

/// What rustfmt makes of `source`.
fn formatted(source: &str) -> String {
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2021", "--emit", "stdout", "--quiet"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("this test needs rustfmt");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "rustfmt refused {source:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Where rustfmt moves a comment or joins and splits lines, a marker ends up at the line it was
/// written for, or is refused; never silently at another one.
#[test]
fn a_formatted_marker_stays_at_its_line_or_is_refused() {
    // Each source holds one marker; `WANT` is what it is written for.
    let mut bound = 0;
    let samples = [
        // Inside a chain.
        ("fn f() { let x = a.iter()\n// ccid:uncovered(native) r\n.map(WANT).collect::<Vec<_>>(); }", "WANT"),
        ("fn f() { a.b()\n    // ccid:uncovered(native) r\n    .WANT(); }", "WANT"),
        // Inside an expression.
        ("fn f() { let x = one +\n// ccid:uncovered(native) r\nWANT + two; }", "WANT"),
        ("fn f() { if first &&\n// ccid:uncovered-arm(native; false; \"WANT > 1\") r\nWANT > 1 {} }", "WANT"),
        ("fn f() { g(\n// ccid:uncovered(native) r\nWANT, b); }", "WANT"),
        // Match arms.
        ("fn f() { match x {\n// ccid:uncovered(native) r\n1 => WANT(),\n_ => (), } }", "WANT"),
        ("fn f() { match x { 1 => (),\n// ccid:uncovered(native) r\n_ => { WANT() } } }", "WANT"),
        ("fn f() { match x { 1 => {\n// ccid:uncovered(native) r\nWANT() } _ => () } }", "WANT"),
        // Places rustfmt may move a comment from.
        ("fn f() { if a { b() }\n// ccid:uncovered(native) r\nelse { WANT() } }", "else"),
        ("fn f() {\n// ccid:uncovered-arm(native; true; \"WANT\") r\nif        WANT { b() } }", "WANT"),
        // A line too long for rustfmt: its first part is the line.
        ("fn f() {\n// ccid:uncovered(native) r\nlet WANT = some_function_with_a_long_name(first_argument_of_it, second_argument_of_it, third_argument);\n}", "WANT"),
        ("fn f() {\n// ccid:uncovered-arm(native; true; \"WANT\") r\nif some_long_condition_of_the_first_kind(argument) && another_long_condition(argument) && WANT { b() } }", "WANT"),
    ];
    for (source, want) in samples {
        let text = formatted(source);
        match markers("a.rs", &text) {
            Ok(found) => {
                assert_eq!(found.len(), 1, "the marker is gone:\n{text}");
                assert!(
                    found[0].source.contains(want),
                    "bound to `{}` in:\n{text}",
                    found[0].source
                );
                bound += 1;
            }
            Err(error) => assert!(error.starts_with("a.rs:"), "{error}"),
        }
    }
    // Refusing everything would pass the loop: these places keep their markers.
    assert_eq!(bound, samples.len());
}
