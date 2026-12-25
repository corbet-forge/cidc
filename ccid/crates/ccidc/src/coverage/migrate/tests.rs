use super::*;

const SOURCE: &str = "fn f(a: u8, b: u8) {\n    gone();\n    if a > 1 && b > 1 {}\n    let _ = \"\nin a string\";\n}\n";

struct Fixture {
    directory: tempfile::TempDir,
    reports: BTreeMap<String, Locations>,
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), SOURCE).unwrap();
    fs::write(root.join("src/other.rs"), "fn other() {}\n").unwrap();
    let branches = BTreeSet::from([[3, 8, 3, 13], [3, 17, 3, 22]]);
    let reports = BTreeMap::from([(
        "native".to_owned(),
        Locations::from([("src/lib.rs".to_owned(), branches)]),
    )]);
    Fixture { directory, reports }
}

fn entry(line: u64, source: &str, more: &str) -> String {
    format!(
        "\n[[coverage.exclusions]]\nfile = \"src/lib.rs\"\nline = {line}\nsource = '{source}'\nreason = \"why {line}\"\n{more}"
    )
}

#[test]
fn entries_become_markers_that_read_back_and_what_cannot_move_stays() {
    let fixture = fixture();
    let root = fixture.directory.path();
    let own = proof::digest(SOURCE.as_bytes());
    let other = proof::digest(b"fn other() {}\n");
    let arm = format!(
        "branch = {{ block = 1, id = 3 }}\nevidence = \"docs/c.md#both\"\nevidence_sources = {{ \"src/lib.rs\" = \"{own}\", \"src/other.rs\" = \"{other}\" }}\n"
    );
    let manifest = format!(
        "# kept\n[coverage]\ngates = [\"source\"]\n{}{}{}",
        entry(2, "gone();", ""),
        entry(3, "if a > 1 && b > 1 {}", &arm),
        entry(5, "in a string\";", ""),
    );
    let migration = migrate(root, &manifest, &fixture.reports).unwrap();
    assert_eq!(
        migration.output,
        [
            "Moved 2 exclusions into markers; 1 stay. Run `cargo fmt --check`.",
            "Stays: src/lib.rs:7 no comment can stand above this line",
        ]
    );
    let [(file, text)] = &migration.files[..] else {
        panic!("{:?}", migration.files);
    };
    assert_eq!(file, "src/lib.rs");
    assert!(
        text.contains("    // ccid:uncovered(native) why 2\n    gone();\n"),
        "{text}"
    );
    assert!(
        text.contains(
            "    // ccid:uncovered-arm(native; false; \"b > 1\") why 3 [evidence: both]\n"
        ),
        "{text}"
    );
    assert!(migration.manifest.starts_with("# kept\n"));
    assert!(migration.manifest.contains("[coverage.evidence.both]"));
    // What was written is a manifest whose record holds over the written source.
    let parsed: ManifestFile = toml::from_str(&migration.manifest).unwrap();
    let config = parsed.coverage.unwrap();
    assert_eq!(config.exclusions.len(), 1);
    fs::write(root.join(file), text).unwrap();
    validate_exclusion(&config.exclusions[0], root).unwrap();
    let found = proof::check(root, &config.evidence, &[]).unwrap();
    assert_eq!(found.len(), 2);
}

#[test]
fn markers_already_in_a_file_keep_the_line_numbers() {
    let fixture = fixture();
    let root = fixture.directory.path();
    let source = "// ccid:uncovered(native) first\nfirst();\nsecond();\nthird();\n";
    fs::write(root.join("src/lib.rs"), source).unwrap();
    let manifest = format!(
        "[coverage]\n{}{}",
        entry(3, "second();", ""),
        entry(4, "third();", "")
    );
    let migration = migrate(root, &manifest, &fixture.reports).unwrap();
    assert_eq!(
        migration.files[0].1,
        "// ccid:uncovered(native) first\nfirst();\n// ccid:uncovered(native) why 3\nsecond();\n// ccid:uncovered(native) why 4\nthird();\n"
    );
}

#[test]
fn an_entry_that_stays_keeps_its_context_beside_a_new_marker() {
    let fixture = fixture();
    let root = fixture.directory.path();
    fs::write(root.join("src/lib.rs"), "first();\nsecond();\nthird();\n").unwrap();
    let manifest = format!(
        "[coverage]\n{}\n[[coverage.exclusions]]\nfile = \"src/lib.rs\"\nline = 2\nreason = \"r\"\ncontext = [\"first();\", \"second();\", \"third();\"]\nevidence_packages = {{}}\n",
        entry(3, "third();", "")
    );
    let migration = migrate(root, &manifest, &fixture.reports).unwrap();
    fs::write(root.join("src/lib.rs"), &migration.files[0].1).unwrap();
    let parsed: ManifestFile = toml::from_str(&migration.manifest).unwrap();
    let kept = &parsed.coverage.unwrap().exclusions[0];
    assert_eq!(kept.line, 2);
    validate_exclusion(kept, root).unwrap();
}

#[test]
fn a_marker_above_a_closing_brace_stands_where_rustfmt_keeps_it() {
    let lines = BTreeMap::from([(3, vec!["// m".to_owned()])]);
    assert_eq!(
        insert("fn f() {\n    g();\n}\n", &lines),
        "fn f() {\n    g();\n    // m\n}\n"
    );
}

#[test]
fn an_arm_without_a_report_stays_and_a_stale_entry_writes_nothing() {
    let fixture = fixture();
    let root = fixture.directory.path();
    let own = proof::digest(SOURCE.as_bytes());
    let arm = format!(
        "targets = [\"wasm\"]\nbranch = {{ block = 0, id = 0 }}\nevidence_sources = {{ \"src/lib.rs\" = \"{own}\" }}\n"
    );
    let manifest = format!("[coverage]\n{}", entry(3, "if a > 1 && b > 1 {}", &arm));
    let migration = migrate(root, &manifest, &fixture.reports).unwrap();
    assert!(migration.files.is_empty());
    assert_eq!(migration.manifest, manifest);
    assert_eq!(
        migration.output[1],
        "Stays: src/lib.rs:3 an arm, and no report for `wasm`"
    );
    let stale = format!("[coverage]\n{}", entry(2, "other();", ""));
    let error = migrate(root, &stale, &fixture.reports).unwrap_err();
    assert!(error.contains("moved or changed"), "{error}");
}
