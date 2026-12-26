use super::*;
use std::fs;
use tempfile::TempDir;

fn checks(toml: &str) -> BTreeMap<String, Check> {
    toml::from_str(toml).unwrap()
}

fn process_environment() -> Environment {
    std::env::vars_os().collect()
}

/// A workspace of two packages; `features` is the feature table of the first.
fn repository(features: &str) -> TempDir {
    let temp = TempDir::new().unwrap();
    let write = |path: &str, content: &str| {
        let path = temp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    };
    write(
        "Cargo.toml",
        "[workspace]\nmembers=['one','two']\nresolver='2'\n",
    );
    for name in ["one", "two"] {
        let features = if name == "one" { features } else { "" };
        write(
            &format!("{name}/Cargo.toml"),
            &format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n{features}"),
        );
        write(&format!("{name}/src/lib.rs"), "");
    }
    temp
}

const TWO_RUNS: &str = "[test]\nkind='cargo'\nworkspace=true\nall_features=true\n\
    [default-features]\nkind='cargo'\nactions=['test','clippy']\nworkspace=true\n";

#[test]
fn without_optional_features_all_and_default_are_the_same_run() {
    let repository = repository("");
    let said = notices(
        repository.path(),
        &checks(TWO_RUNS),
        true,
        None,
        &process_environment(),
    );
    assert_eq!(
        said,
        ["checks default-features and test run the same tests (same packages, features, targets and toolchain); their declarations differ in actions, all_features"]
    );
}

#[test]
fn a_feature_that_is_not_a_default_keeps_the_two_runs_apart() {
    for features in [
        "[features]\nextra=[]\n",
        "[features]\ndefault=['a']\na=[]\nextra=['a']\n",
    ] {
        let repository = repository(features);
        let said = notices(
            repository.path(),
            &checks(TWO_RUNS),
            true,
            None,
            &process_environment(),
        );
        assert!(said.is_empty(), "{features}: {said:?}");
    }
    // Every feature on by default: again the same run.
    let repository = repository("[features]\ndefault=['a']\na=['b']\nb=[]\n");
    let said = notices(
        repository.path(),
        &checks(TWO_RUNS),
        true,
        None,
        &process_environment(),
    );
    assert_eq!(said.len(), 1, "{said:?}");
}

#[test]
fn a_test_command_is_compared_as_cargo_would_select_it() {
    let repository = repository("[features]\nextra=[]\n");
    let manifest = "[all]\nkind='cargo'\nworkspace=true\nfeatures=['extra']\n\
        [spelled]\nkind='commands'\ncommands=[['cargo','test','--locked','-p','one','--package=two','-F','one/extra','--color','never','-q']]\n\
        [copy]\nkind='commands'\ncommands=[['cargo','test','--all-features','--workspace'],['cargo','test','--all-features','--workspace']]\n";
    let said = notices(
        repository.path(),
        &checks(manifest),
        true,
        None,
        &process_environment(),
    );
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(said[0].starts_with("checks all and copy "), "{said:?}");
    assert!(said[1].starts_with("checks all and spelled "), "{said:?}");
    assert!(said[2].starts_with("checks copy and spelled "), "{said:?}");
}

#[test]
fn a_dependency_feature_keeps_a_run_apart() {
    let repository = repository("");
    let manifest = "[test]\nkind='cargo'\nworkspace=true\n\
        [precise]\nkind='commands'\ncommands=[['cargo','test','--workspace','--features','serde_json/arbitrary_precision']]\n";
    let said = notices(
        repository.path(),
        &checks(manifest),
        true,
        None,
        &process_environment(),
    );
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn all_targets_of_a_check_and_of_a_command_are_the_same_targets() {
    let repository = repository("");
    let manifest = "[test]\nkind='cargo'\nworkspace=true\nall_targets=true\n\
        [spelled]\nkind='commands'\ncommands=[['cargo','test','--workspace','--all-targets']]\n";
    let said = notices(
        repository.path(),
        &checks(manifest),
        true,
        None,
        &process_environment(),
    );
    assert_eq!(said.len(), 1, "{said:?}");
}

#[test]
fn what_selects_other_tests_keeps_two_checks_apart() {
    let repository = repository("[features]\ndefault=['a']\na=[]\n");
    for command in [
        "'cargo','test','--release','--workspace'",
        "'cargo','test','--workspace','--all-targets'",
        "'cargo','test','--workspace','--test','it'",
        "'cargo','test','--workspace','--target','wasm32-unknown-unknown'",
        "'cargo','test','--workspace','--no-default-features'",
        "'cargo','test','--workspace','--exclude','two'",
        "'cargo','test','-p','one'",
        "'cargo','test','--workspace','--','--ignored'",
        "'cargo','test','--workspace','a_filter'",
        "'cargo','+nightly','test','--workspace'",
        "'rustup','run','1.90','cargo','test','--workspace'",
        // Not read for certain, so not compared.
        "'cargo','test','--workspace','--manifest-path','one/Cargo.toml'",
        "'cargo','test','-p','one@0.1.0'",
        "'cargo','test','--workspace','--exclude','t*'",
        "'cargo','test','--workspace','--color'",
        "'cargo','clippy','--workspace'",
    ] {
        let manifest = format!(
            "[test]\nkind='cargo'\nworkspace=true\n[other]\nkind='commands'\ncommands=[[{command}]]\n"
        );
        let said = notices(
            repository.path(),
            &checks(&manifest),
            true,
            None,
            &process_environment(),
        );
        assert!(said.is_empty(), "{command}: {said:?}");
    }
}

#[test]
fn equal_declarations_are_said_to_be_equal_and_other_kinds_do_not_test() {
    let repository = repository("");
    let manifest = "[a]\nkind='cargo'\n[b]\nkind='cargo'\n[c]\nkind='cargo'\nactions=['clippy']\n\
        [coverage]\nkind='commands'\ncommands=[['ccid','coverage','run']]\n[n]\nkind='nix'\n";
    let said = notices(
        repository.path(),
        &checks(manifest),
        // Coverage beside them has its own test below.
        false,
        None,
        &process_environment(),
    );
    assert_eq!(
        said,
        ["checks a and b run the same tests (same packages, features, targets and toolchain); their declarations are identical"]
    );
}

#[test]
fn nothing_is_said_without_two_checks_or_a_workspace() {
    let one = "[a]\nkind='commands'\ncommands=[['cargo','test'],['cargo','test']]\n";
    let repository = repository("");
    assert!(notices(
        repository.path(),
        &checks(one),
        true,
        None,
        &process_environment()
    )
    .is_empty());
    let elsewhere = TempDir::new().unwrap();
    assert!(notices(
        elsewhere.path(),
        &checks(TWO_RUNS),
        true,
        None,
        &process_environment()
    )
    .is_empty());
    let without_cargo = Environment::from([("PATH".into(), elsewhere.path().into())]);
    assert!(notices(
        repository.path(),
        &checks(TWO_RUNS),
        true,
        None,
        &without_cargo
    )
    .is_empty());
}

#[test]
fn tests_that_coverage_runs_again_are_named() {
    let repository = repository("");
    let manifest = "[test]\nkind='cargo'\nworkspace=true\n\
        [coverage]\nkind='commands'\ncommands=[['ccid','coverage','run']]\n";
    let said = notices(
        repository.path(),
        &checks(manifest),
        true,
        None,
        &process_environment(),
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with("check test runs tests that check coverage runs again"),
        "{said:?}"
    );
    // Narrowed coverage arguments of the manifest: nothing is claimed.
    let said = notices(
        repository.path(),
        &checks(manifest),
        false,
        None,
        &process_environment(),
    );
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn a_doctests_check_beside_coverage_doctests_is_a_duplicate() {
    let repository = repository("");
    let manifest = r#"
[coverage]
kind = "commands"
commands = [["ccid", "coverage", "run"]]
[doctests]
kind = "commands"
commands = [["cargo", "test", "--locked", "--doc", "--workspace", "--all-features"]]
"#;
    let arguments: Vec<String> = ccidc::coverage::DEFAULT_LLVM_COV
        .iter()
        .map(|argument| (*argument).to_owned())
        .collect();
    let said = notices(
        repository.path(),
        &checks(manifest),
        false,
        Some(&arguments),
        &process_environment(),
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("checks coverage and doctests run the same tests"));
    let without = notices(
        repository.path(),
        &checks(manifest),
        false,
        None,
        &process_environment(),
    );
    assert!(without.is_empty(), "{without:?}");
}

/// The advice for the tests never asks for the run of the examples that the other notice then calls a duplicate.
#[test]
fn both_notices_together_do_not_contradict_each_other() {
    let repository = repository("");
    let arguments: Vec<String> = ccidc::coverage::DEFAULT_LLVM_COV
        .iter()
        .map(|argument| (*argument).to_owned())
        .collect();
    let said = |target: &str, examples: Option<&[String]>| {
        let manifest = format!(
            "[test]\nkind='cargo'\nworkspace=true\nall_features=true\n\
             [coverage]\nkind='commands'\ncommands=[['ccid','coverage','run'{target}]]\n\
             [doctests]\nkind='commands'\n\
             commands=[['cargo','test','--doc','--workspace','--all-features']]\n"
        );
        notices(
            repository.path(),
            &checks(&manifest),
            true,
            examples,
            &process_environment(),
        )
    };
    let both = said("", Some(&arguments));
    assert_eq!(both.len(), 2, "{both:?}");
    assert!(both[0].starts_with("checks coverage and doctests run the same tests"));
    assert!(both[1].contains("(keep a run for default-feature tests,"));
    let tests_only = said("", None);
    assert_eq!(tests_only.len(), 1, "{tests_only:?}");
    assert!(
        tests_only[0].contains("(keep a run for documentation examples and default-feature tests,")
    );
    // One target runs the examples too, but its tests are not known to be those of the host.
    let one_target = said(",'--target','native'", Some(&arguments));
    assert_eq!(one_target.len(), 1, "{one_target:?}");
    assert!(one_target[0].starts_with("checks coverage and doctests run the same tests"));
}
