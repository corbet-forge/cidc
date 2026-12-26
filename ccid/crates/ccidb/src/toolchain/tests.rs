use super::*;

#[test]
fn llvm_tools_accepts_current_and_legacy_shapes() {
    for line in [
        "llvm-tools-x86_64-unknown-linux-gnu",
        "llvm-tools-x86_64-unknown-linux-gnu (installed)",
        "llvm-tools-preview",
        "llvm-tools-preview-x86_64-unknown-linux-gnu",
        "rustfmt-x86_64-unknown-linux-gnu\nllvm-tools-aarch64-apple-darwin",
    ] {
        assert!(has_llvm_tools(line), "{line:?} must be accepted");
    }
}

#[test]
fn llvm_tools_refuses_loose_shapes() {
    for line in [
        "",
        "llvm-tools",
        "llvm-tools-x86_64",
        "llvm-toolsx86_64-unknown-linux-gnu",
        "llvm-tools-preview-x86_64",
        "llvm-tools-previewx",
        "my-llvm-tools-x86_64-unknown-linux-gnu",
        "llvm-tools-X86_64-unknown-linux-gnu",
        "clippy-x86_64-unknown-linux-gnu",
    ] {
        assert!(!has_llvm_tools(line), "{line:?} must be refused");
    }
}

#[test]
fn target_pairs_split_at_the_first_colon() {
    assert_eq!(
        parse_target("stable:wasm32-unknown-unknown").unwrap(),
        ("stable".into(), "wasm32-unknown-unknown".into())
    );
    assert_eq!(
        parse_target("nightly:a:b").unwrap(),
        ("nightly".into(), "a:b".into())
    );
    for bad in ["", "stable", ":x", "stable:"] {
        assert!(parse_target(bad).is_err(), "{bad:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_lock_of_another_user_says_which_setting_gives_the_folder() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("install.lock.gate");
    fs::write(&path, "").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
    // Root opens it all the same: then there is nothing to say.
    if let Err(error) = open_lock(&path) {
        let error = error.to_string();
        assert!(error.contains("CI_CACHE_ROOT"), "{error}");
    }
}

#[test]
fn a_lock_that_cannot_be_opened_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("install.lock.gate");
    fs::create_dir(&path).unwrap();
    let error = open_lock(&path).unwrap_err().to_string();
    assert!(
        error.starts_with(&format!("cannot open the lock {}: ", path.display())),
        "{error}"
    );
}

#[test]
fn lock_wait_times_out_and_is_released_by_drop() {
    let dir = std::env::temp_dir().join(format!("ccid-tc-unit-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("lock");
    let first = open_lock(&path).unwrap();
    acquire(&first, Mode::Exclusive, Duration::from_secs(1), "t").unwrap();
    let second = open_lock(&path).unwrap();
    let started = Instant::now();
    assert!(acquire(&second, Mode::Shared, Duration::from_millis(300), "t").is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(first);
    acquire(&second, Mode::Shared, Duration::from_secs(1), "t").unwrap();
    drop(second);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_list_names_each_archive_once_with_a_whole_checksum() {
    let mut names = std::collections::BTreeSet::new();
    for line in WASM_BINDGEN_SHA256.lines() {
        let (sha256, name) = line.split_once("  ").unwrap();
        assert!(sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(names.insert(name), "{name}");
        assert_eq!(listed_sha256(name), Some(sha256));
    }
    assert_eq!(listed_sha256("wasm-bindgen-9.9.9.tar.gz"), None);
}

#[test]
fn a_stored_archive_is_used_only_while_it_has_the_checksum_ccid_brings() {
    let root = tempfile::tempdir().unwrap();
    let served = root.path().join("served.tar.gz");
    fs::write(&served, "the release").unwrap();
    let expected = sha256_file(&served).unwrap();
    let url = format!("file://{}", served.display());
    let environment: Environment = [
        ("PATH", std::env::var_os("PATH").unwrap()),
        ("CCID_TOOL_ROOT", root.path().join("tools").into_os_string()),
        ("CCID_RETRY_PAUSE", "0".into()),
    ]
    .into_iter()
    .map(|(name, value)| (name.into(), value))
    .collect();
    let take = || stored_archive("1.2.3", &expected, &url, "a.tar.gz", &environment);
    let store = root.path().join("tools/ccid-declared-tools/wasm-bindgen");
    // Another job left half a file, and a planted archive under the right name.
    let kept = store.join(format!("1.2.3-{expected}"));
    fs::create_dir_all(&kept).unwrap();
    fs::write(store.join("1.2.3.part"), "half").unwrap();
    fs::write(kept.join("a.tar.gz"), "planted").unwrap();
    assert_eq!(fs::read_to_string(take().unwrap()).unwrap(), "the release");
    assert!(!store.join("1.2.3.part").exists());
    // Then nothing is fetched any more, and what is changed afterwards is not used.
    fs::remove_file(&served).unwrap();
    assert!(take().is_ok());
    fs::write(kept.join("a.tar.gz"), "planted").unwrap();
    assert!(take().is_err());
    // A server that now answers other bytes is refused and leaves nothing.
    fs::write(&served, "other bytes").unwrap();
    assert!(take().unwrap_err().to_string().contains("sha256 mismatch"));
    assert_eq!(
        fs::read_to_string(kept.join("a.tar.gz")).unwrap(),
        "planted"
    );
    assert!(!store.join("1.2.3.part").exists());
}
