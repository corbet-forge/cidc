//! cidf's adapters take `cqlt` from this repository by its git URL. The root `[patch]` must turn that into the
//! workspace member, or the tools built here link a second copy from the forge next to the one under test.

#[test]
fn the_lock_holds_one_cqlt_and_it_is_the_workspace_member() {
    let lock =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../Cargo.lock")).unwrap();
    let copies: Vec<&str> = lock
        .split("[[package]]")
        .filter(|package| package.contains("\nname = \"cqlt\"\n"))
        .collect();
    assert_eq!(copies.len(), 1, "cqlt copies in Cargo.lock: {copies:?}");
    assert!(
        !copies[0].contains("\nsource = "),
        "cqlt comes from outside: {}",
        copies[0]
    );
}
