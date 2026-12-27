use super::*;

const FORBID: &str = "//! Doc.\n#![forbid(unsafe_code)]\n";

fn package(name: &str, extra: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n{extra}")
}

fn lints(level: &str) -> String {
    format!("[lints.rust]\nunsafe_code = \"{level}\"\n")
}

fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    for (file, text) in files {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
    }
    git(&["add", "-A"]);
    dir
}

fn lines(dir: &tempfile::TempDir, list: &str) -> Vec<String> {
    judge(dir.path(), &Allowlist::parse(list).unwrap())
        .unwrap()
        .findings
        .into_iter()
        .map(|f| format!("{}: {}: {}", f.package, f.file, f.what))
        .collect()
}

#[test]
fn every_package_and_every_crate_root_is_asked_also_outside_the_workspace() {
    let root = format!(
        "{}[workspace]\nmembers = [\"core\"]\nexclude = [\"fuzz\"]\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n[lints]\nworkspace = true\n",
        package("app", "")
    );
    let dir = repo(&[
        ("Cargo.toml", &root),
        ("src/lib.rs", FORBID),
        (
            "src/bin/tool.rs",
            "fn main() {}\n// #![forbid(unsafe_code)]\n",
        ),
        (
            "build.rs",
            "#![cfg_attr(unix, forbid(unsafe_code))]\nfn main() {}\n",
        ),
        ("tests/it.rs", FORBID),
        (
            "core/Cargo.toml",
            &package("core-part", "[lints]\nworkspace = true\n"),
        ),
        ("core/src/lib.rs", "#![forbid(missing_docs, unsafe_code)]\n"),
        ("fuzz/Cargo.toml", &package("fuzzing", "")),
        ("fuzz/src/main.rs", "fn main() {}\n"),
    ]);
    assert_eq!(
        lines(&dir, ""),
        [
            "app: build.rs: missing #![forbid(unsafe_code)]",
            "app: src/bin/tool.rs: missing #![forbid(unsafe_code)]",
            "fuzzing: fuzz/Cargo.toml: missing lint unsafe_code = \"forbid\"",
            "fuzzing: fuzz/src/main.rs: missing #![forbid(unsafe_code)]",
        ]
    );
    // nothing was written: no lock file, no target folder
    assert!(!dir.path().join("Cargo.lock").exists());
    assert!(!dir.path().join("target").exists());
}

fn capture(dir: &tempfile::TempDir, mode: Mode) -> (u8, String, String) {
    let options = Options {
        repo: dir.path().to_path_buf(),
        allowlist: ".ci/safe-rust.toml".into(),
        mode,
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run_to(&options, &mut stdout, &mut stderr).unwrap();
    (
        code,
        String::from_utf8(stdout).unwrap(),
        String::from_utf8(stderr).unwrap(),
    )
}

#[test]
fn program_build_script_integration_test_example_and_benchmark_crate_roots() {
    let manifest = package(
        "all-roots",
        &format!(
            "{}\n[[bin]]\nname = \"custom\"\npath = \"cmd/entry.rs\"\n",
            lints("forbid")
        ),
    );
    // All six crate root kinds missing #![forbid(unsafe_code)] are reported via cargo metadata.
    let missing = repo(&[
        ("Cargo.toml", &manifest),
        ("src/lib.rs", "pub fn f() {}\n"),
        ("cmd/entry.rs", "fn main() {}\n"),
        ("build.rs", "fn main() {}\n"),
        ("tests/integration.rs", "#[test] fn t() {}\n"),
        ("examples/demo.rs", "fn main() {}\n"),
        ("benches/perf.rs", "fn main() {}\n"),
    ]);
    assert_eq!(
        lines(&missing, ""),
        [
            "all-roots: benches/perf.rs: missing #![forbid(unsafe_code)]",
            "all-roots: build.rs: missing #![forbid(unsafe_code)]",
            "all-roots: cmd/entry.rs: missing #![forbid(unsafe_code)]",
            "all-roots: examples/demo.rs: missing #![forbid(unsafe_code)]",
            "all-roots: src/lib.rs: missing #![forbid(unsafe_code)]",
            "all-roots: tests/integration.rs: missing #![forbid(unsafe_code)]",
        ]
    );
    // Once every root carries #![forbid(unsafe_code)], every target kind passes.
    let passing = repo(&[
        ("Cargo.toml", &manifest),
        ("src/lib.rs", FORBID),
        ("cmd/entry.rs", &format!("{FORBID}fn main() {{}}\n")),
        ("build.rs", &format!("{FORBID}fn main() {{}}\n")),
        (
            "tests/integration.rs",
            &format!("{FORBID}#[test] fn t() {{}}\n"),
        ),
        ("examples/demo.rs", &format!("{FORBID}fn main() {{}}\n")),
        ("benches/perf.rs", &format!("{FORBID}fn main() {{}}\n")),
    ]);
    assert_eq!(lines(&passing, ""), Vec::<String>::new());
}

#[test]
fn standalone_package_outside_workspace_and_table_lint_form() {
    // A standalone package with its own [workspace] outside a virtual workspace root, plus table lint syntax.
    let dir = repo(&[
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"member\"]\n[workspace.lints.rust]\nunsafe_code = { level = \"forbid\", priority = -1 }\n",
        ),
        (
            "member/Cargo.toml",
            &package("member", "[lints]\nworkspace = true\n"),
        ),
        ("member/src/lib.rs", FORBID),
        (
            "tools/helper/Cargo.toml",
            &package(
                "standalone-helper",
                "[workspace]\n[lints.rust]\nunsafe_code = { level = \"forbid\", priority = 1 }\n",
            ),
        ),
        ("tools/helper/src/lib.rs", "pub fn missing_attr() {}\n"),
    ]);
    assert_eq!(
        lines(&dir, ""),
        ["standalone-helper: tools/helper/src/lib.rs: missing #![forbid(unsafe_code)]"]
    );
}

#[test]
fn workspace_lints_without_unsafe_code_fails() {
    let dir = repo(&[
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\"]\n[workspace.lints.rust]\nunused_must_use = \"deny\"\n",
        ),
        ("a/Cargo.toml", &package("a", "[lints]\nworkspace = true\n")),
        ("a/src/lib.rs", FORBID),
    ]);
    assert_eq!(
        lines(&dir, ""),
        ["a: a/Cargo.toml: missing lint unsafe_code = \"forbid\""]
    );
}

#[test]
fn an_exception_needs_deny_publish_false_and_the_named_file() {
    let entry = "[[allow]]\npackage = \"helper\"\nfile = \"src/raw.rs\"\nreason = \"r\"\n";
    let lib = "#![deny(unsafe_code)]\nmod raw;\n";
    let raw = "#[allow(unsafe_code)]\npub fn f() {}\n";
    let manifest = package("helper", &format!("publish = false\n{}", lints("deny")));
    let dir = repo(&[
        ("Cargo.toml", &manifest),
        ("src/lib.rs", lib),
        ("src/raw.rs", raw),
    ]);
    assert_eq!(lines(&dir, entry), Vec::<String>::new());
    assert_eq!(
        lines(&dir, ""),
        [
            "helper: Cargo.toml: unsafe_code is \"deny\" but no [[allow]] entry of .ci/safe-rust.toml names it",
            "helper: src/lib.rs: missing #![forbid(unsafe_code)]",
            "helper: src/raw.rs: allows unsafe_code but no [[allow]] entry names the file",
        ]
    );
    let dir = repo(&[
        ("Cargo.toml", &package("helper", &lints("forbid"))),
        ("src/lib.rs", FORBID),
    ]);
    assert_eq!(
        lines(&dir, entry),
        [
            "helper: Cargo.toml: a package with an [[allow]] entry must say publish = false",
            "helper: Cargo.toml: has an [[allow]] entry, so unsafe_code must be \"deny\"",
        ]
    );
    let judged = judge(dir.path(), &Allowlist::parse(entry).unwrap()).unwrap();
    assert_eq!(judged.unused, ["src/raw.rs"]);
}

#[test]
fn exception_with_safe_rust_allow_table_and_root_file_passes() {
    let entry = concat!(
        "[[safe-rust.allow]]\n",
        "package = \"example-test-helper\"\n",
        "file = \"tests/helper/src/lib.rs\"\n",
        "reason = \"The profiling runtime offers its capture only as an unsafe function.\"\n",
    );
    let dir = repo(&[
        (
            "tests/helper/Cargo.toml",
            &package(
                "example-test-helper",
                &format!("publish = false\n{}", lints("deny")),
            ),
        ),
        (
            "tests/helper/src/lib.rs",
            "#![deny(unsafe_code)]\n#[allow(unsafe_code)]\npub fn capture() {}\n",
        ),
    ]);
    assert_eq!(lines(&dir, entry), Vec::<String>::new());
}

#[test]
fn published_package_with_entry_fails_for_default_and_named_registry() {
    let entry = "[[allow]]\npackage = \"shipped\"\nfile = \"src/raw.rs\"\nreason = \"r\"\n";
    let raw = "#[allow(unsafe_code)]\npub fn f() {}\n";
    let lib = "#![deny(unsafe_code)]\nmod raw;\n";

    // Default (omitted publish) means publishable and cannot carry an entry.
    let implicit = repo(&[
        ("Cargo.toml", &package("shipped", &lints("deny"))),
        ("src/lib.rs", lib),
        ("src/raw.rs", raw),
    ]);
    assert_eq!(
        lines(&implicit, entry),
        ["shipped: Cargo.toml: a package with an [[allow]] entry must say publish = false"]
    );

    // Explicit registry list is also published and cannot carry an entry.
    let explicit = repo(&[
        (
            "Cargo.toml",
            &package(
                "shipped",
                &format!("publish = [\"crates-io\"]\n{}", lints("deny")),
            ),
        ),
        ("src/lib.rs", lib),
        ("src/raw.rs", raw),
    ]);
    assert_eq!(
        lines(&explicit, entry),
        ["shipped: Cargo.toml: a package with an [[allow]] entry must say publish = false"]
    );
}

#[test]
fn allow_in_unexcepted_file_and_mismatched_entry_package_fail() {
    // Package `helper` has an entry naming a file that actually belongs to `other`.
    let entry = "[[allow]]\npackage = \"helper\"\nfile = \"other/src/raw.rs\"\nreason = \"r\"\n";
    let dir = repo(&[
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"helper\", \"other\"]\n",
        ),
        (
            "helper/Cargo.toml",
            &package("helper", &format!("publish = false\n{}", lints("deny"))),
        ),
        ("helper/src/lib.rs", "#![deny(unsafe_code)]\n"),
        ("other/Cargo.toml", &package("other", &lints("forbid"))),
        ("other/src/lib.rs", &format!("{FORBID}mod raw;\n")),
        ("other/src/raw.rs", "#[allow(unsafe_code)]\npub fn f() {}\n"),
    ]);
    assert_eq!(
        lines(&dir, entry),
        [
            "helper: helper/Cargo.toml: unsafe_code is \"deny\" but no [[allow]] entry of .ci/safe-rust.toml names it",
            "helper: helper/src/lib.rs: missing #![forbid(unsafe_code)]",
            "helper: other/src/raw.rs: an [[allow]] entry names package \"helper\", but the file belongs to \"other\"",
            "other: other/src/raw.rs: allows unsafe_code but no [[allow]] entry names the file",
        ]
    );
}

#[test]
fn entry_naming_missing_package_fails() {
    let entry = "[[allow]]\npackage = \"ghost\"\nfile = \"src/lib.rs\"\nreason = \"r\"\n";
    let dir = repo(&[
        ("Cargo.toml", &package("real", &lints("forbid"))),
        ("src/lib.rs", FORBID),
    ]);
    assert_eq!(
        lines(&dir, entry),
        ["ghost: .ci/safe-rust.toml: an entry names a package the repository does not have"]
    );
}

#[test]
fn failure_lines_follow_the_order_format() {
    let dir = repo(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"cli\", \"core\"]\n"),
        ("cli/Cargo.toml", &package("example-cli", &lints("forbid"))),
        ("cli/src/lib.rs", FORBID),
        ("cli/src/bin/tool.rs", "fn main() {}\n"),
        ("core/Cargo.toml", &package("example-core", &lints("deny"))),
        ("core/src/lib.rs", FORBID),
    ]);
    let (code, stdout, stderr) = capture(&dir, Mode::Enforce);
    assert_eq!(code, 1);
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            "safe-rust: example-cli: cli/src/bin/tool.rs: missing #![forbid(unsafe_code)]",
            "safe-rust: example-core: core/Cargo.toml: unsafe_code is \"deny\" but no [[allow]] entry of .ci/safe-rust.toml names it",
            "safe-rust: 2 package(s) checked, 2 finding(s), 0 exception(s) (enforce mode)",
        ]
    );
}

#[test]
fn a_manifest_cargo_refuses_is_a_finding() {
    let dir = repo(&[("fixtures/Cargo.toml", "[package]\nname = \"{{name}}\"\n")]);
    let found = lines(&dir, "");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("?: fixtures/Cargo.toml: cargo metadata cannot read it:"));
}

#[test]
fn attributes_are_read_as_tokens() {
    let reads = |text: &str| allows_unsafe(&tokens(text).unwrap());
    assert!(reads("#[allow(unsafe_code)] fn f() {}"));
    assert!(reads("#[allow(unsafe_code, reason = \"ffi\")] fn f() {}"));
    assert!(reads("#![allow(dead_code, unsafe_code)]"));
    assert!(reads(
        "mod m { #[cfg_attr(unix, expect(unsafe_code))] fn f() {} }"
    ));
    assert!(reads(
        "macro_rules! m { () => { #[warn(unsafe_code)] fn f() {} } }"
    ));
    assert!(!reads(
        "// #[allow(unsafe_code)]\nconst S: &str = \"#[allow(unsafe_code)]\";"
    ));
    assert!(!reads(
        "#![forbid(unsafe_code)] fn allow(unsafe_code: u8) {}"
    ));
    assert!(!reads(
        "#[allow(reason = \"unsafe_code\", dead_code)] fn f() {}"
    ));
    assert!(!reads("#[allow(clippy::unsafe_code)] fn f() {}"));

    let root = |text: &str| root_says(&tokens(text).unwrap(), &["forbid"]);
    assert!(root("#!/usr/bin/env run\n#![forbid(unsafe_code)]\n"));
    assert!(root("#![forbid(unsafe_code, reason = \"no unsafe\")]\n"));
    assert!(!root("#![forbid(clippy::unsafe_code)]\n"));
    assert!(!root("#![forbid[unsafe_code]]\n"));
    assert!(!root("#![forbid(unsafe_code) extra]\n"));
}

#[test]
fn report_mode_passes_and_enforce_mode_fails() {
    let dir = repo(&[("Cargo.toml", &package("a", "")), ("src/lib.rs", "")]);
    let options = |mode| Options {
        repo: dir.path().to_path_buf(),
        allowlist: ".ci/safe-rust.toml".into(),
        mode,
    };
    assert_eq!(run(&options(Mode::Report)).unwrap(), 0);
    assert_eq!(run(&options(Mode::Enforce)).unwrap(), 1);
}

#[test]
fn repository_without_rust_says_so_and_passes() {
    let none = repo(&[("README.md", "no rust here\n")]);
    for (mode, label) in [(Mode::Report, "report"), (Mode::Enforce, "enforce")] {
        let (code, stdout, stderr) = capture(&none, mode);
        assert_eq!(code, 0);
        assert!(stderr.is_empty(), "{stderr}");
        assert_eq!(
            stdout,
            format!("safe-rust: no Rust packages ({label} mode)\n")
        );
    }
}

#[test]
fn the_exceptions_need_every_field_and_one_entry_per_file() {
    assert!(Allowlist::parse("[[allow]]\npackage = \"a\"\nfile = \"f\"\n").is_err());
    assert!(
        Allowlist::parse("[[allow]]\npackage = \"a\"\nfile = \"f\"\nreason = \" \"\n").is_err()
    );
    assert!(
        Allowlist::parse("[[allow]]\npackage = \"a\"\nfile = \"../f\"\nreason = \"r\"\n").is_err()
    );
    assert!(
        Allowlist::parse("[[allow]]\npackage = \"a\"\nfile = \"/f\"\nreason = \"r\"\n").is_err()
    );
    assert!(
        Allowlist::parse("[[allow]]\npackage = \"a\"\nfile = \"a\\\\b.rs\"\nreason = \"r\"\n")
            .is_err()
    );
    assert!(Allowlist::parse(
        "[[allow]]\npackage = \"a\"\nfile = \"f\"\nreason = \"r\"\nextra = 1\n"
    )
    .is_err());
    let one = "[[allow]]\npackage = \"a\"\nfile = \"f\"\nreason = \"r\"\n";
    assert!(Allowlist::parse(one).is_ok());
    assert!(Allowlist::parse(&format!("{one}{one}")).is_err());
    let alt = "[[safe-rust.allow]]\npackage = \"a\"\nfile = \"f\"\nreason = \"r\"\n";
    assert_eq!(Allowlist::parse(alt).unwrap().allow.len(), 1);
    assert!(Allowlist::parse(&format!("{one}{alt}")).is_err());
}
