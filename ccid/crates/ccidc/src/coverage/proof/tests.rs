use super::*;

const PLAIN: &str = "fn f() {\n    g();\n}\n";
const MARKED: &str = "fn f() {\n    // ccid:uncovered(native) why [evidence: host]\n    g();\n}\n";

fn repository(source: &str) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir_all(directory.path().join("src")).unwrap();
    fs::write(directory.path().join("src/lib.rs"), source).unwrap();
    directory
}

fn records(toml: &str) -> BTreeMap<String, Proof> {
    toml::from_str(toml).unwrap()
}

fn record(source: &str) -> BTreeMap<String, Proof> {
    records(&format!(
        "[host]\nhashed = \"sha256-without-markers\"\nsources = {{ \"src/lib.rs\" = \"{}\" }}\n",
        digest(source.as_bytes())
    ))
}

#[test]
fn a_digest_leaves_out_marker_lines_and_nothing_else() {
    let plain = format!("{:x}", sha2::Sha256::digest(PLAIN));
    assert_eq!(digest(PLAIN.as_bytes()), plain);
    assert_eq!(digest(MARKED.as_bytes()), plain);
    for other in [
        "fn f() {\n    // a remark\n    g();\n}\n",
        "fn f() {\n    \"\n// ccid:uncovered(native) why\n\";\n    g();\n}\n",
        "fn f() {\n    g();\n} // \n",
        "m! { \"\n// ccid:uncovered(native) why\n\" }\nfn f() {\n    g();\n}\n",
    ] {
        assert_ne!(digest(other.as_bytes()), plain, "{other:?}");
    }
}

#[test]
fn a_named_record_that_holds_passes() {
    let directory = repository(MARKED);
    let found = check(directory.path(), &record(PLAIN), &[]).unwrap();
    assert_eq!(found.len(), 1);
}

#[test]
fn the_notice_names_the_markers_the_base_does_not_have() {
    // Long enough that git still sees the same file after the change below.
    let rest = "fn kept() {}\n".repeat(20);
    let source = format!("// ccid:uncovered(native) old\nfn old() {{}}\n{rest}");
    let directory = repository(&source);
    let root = directory.path();
    let git = |arguments: &[&str]| {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        let mut all = identity.to_vec();
        all.extend(["-c", "commit.gpgsign=false"]);
        all.extend(arguments);
        String::from_utf8(git_output(root, &all).expect("git"))
            .unwrap()
            .trim()
            .to_owned()
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "one"]);
    let base = git(&["rev-parse", "HEAD"]);
    // The old marker moves down and its file is renamed; one marker is added.
    git(&["mv", "src/lib.rs", "src/moved.rs"]);
    fs::write(
        root.join("src/moved.rs"),
        format!("\n{source}// ccid:uncovered(wasm) added\nfn new() {{}}\n"),
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "two"]);
    let found = check(root, &BTreeMap::new(), &[]).unwrap();
    assert_eq!(
        notice(root, &found, Some(&base), &[]),
        [
            format!("Coverage markers: 2, of them new since {}: 1", &base[..12]),
            "New coverage marker: src/moved.rs:24 added".to_owned(),
        ]
    );
}

#[test]
fn without_a_base_the_notice_refuses_nothing() {
    let directory = repository(MARKED);
    let found = check(directory.path(), &record(PLAIN), &[]).unwrap();
    let lines = notice(directory.path(), &found, None, &[]);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].starts_with("Coverage markers: 1; which are new cannot be told"));
}

#[test]
fn what_does_not_hold_is_refused() {
    let digest = digest(PLAIN.as_bytes());
    for (source, table, message) in [
        (MARKED, record("fn g() {}\n"), "`src/lib.rs` changed"),
        (
            MARKED,
            BTreeMap::new(),
            "src/lib.rs:2: unknown evidence `host`",
        ),
        (PLAIN, record(PLAIN), "no marker names it"),
        (MARKED, records("[host]\n"), "holds no"),
        (
            MARKED,
            records(&format!(
                "[host]\nsources = {{ \"src/lib.rs\" = \"{digest}\" }}\n"
            )),
            "need `hashed",
        ),
        (
            MARKED,
            records(
                "[host]\nhashed = \"sha256-without-markers\"\nsources = { \"../x\" = \"0\" }\n",
            ),
            "`../x`",
        ),
    ] {
        let directory = repository(source);
        let error = check(directory.path(), &table, &[]).unwrap_err();
        assert!(error.contains(message), "{message}: {error}");
    }
}

#[test]
fn an_unknown_way_of_hashing_is_not_read() {
    let read: Result<BTreeMap<String, Proof>, _> =
        toml::from_str("[host]\nhashed = \"md5\"\ndoc = \"d\"\n");
    assert!(read.is_err());
}
