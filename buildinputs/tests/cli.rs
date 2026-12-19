//! The cases of the old `tools/buildinputs.test.sh`, on synthetic trees: a delivered Nix file that reads a repository path outside
//! the build inputs fails the check; covered paths, comments, check-only Nix files, declared targets and paths that do not exist pass.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Tree {
        let dir =
            std::env::temp_dir().join(format!("buildinputs-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Tree(dir)
    }
    fn write(&self, rel: &str, content: &str) {
        let p = self.0.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }
    fn list(&self, extra: &str) {
        self.write(
            "deploy/inputs.sh",
            &format!("#!/bin/sh\nBUILD_INPUTS=\"hosts nix deploy {extra}\"\n"),
        );
    }
    fn run(&self, extra: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_buildinputs"));
        cmd.args(["--inputs-from", "deploy/inputs.sh:BUILD_INPUTS"])
            .args(extra)
            .arg(&self.0);
        cmd.output().unwrap()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).trim_end().to_string()
}

fn base(name: &str) -> Tree {
    let t = Tree::new(name);
    t.write("tools/queue/land.sh", "");
    t.write("checks/x.nix", "");
    t.write("hosts/queue.nix", "{ pkgs, ... }: {\n  # a comment naming ../tools/queue/gone.sh\n  x = \"${../tools/queue/land.sh}\";\n}\n");
    t.write(
        "nix/checks.nix",
        "{ y = ../tools/queue/land.sh; z = ../checks/x.nix; w = ../tools/none.sh; }\n",
    );
    t
}

#[test]
fn an_uncovered_host_read_fails() {
    let t = base("uncovered");
    t.list("");
    // nix/checks.nix only feeds checks: declared as such, as the old tool had it built in
    t.write("exempt.txt", "# check-only files\nnix/checks.nix\n\n");
    let exempt = t.0.join("exempt.txt");
    let o = t.run(&[
        "--not-delivered",
        exempt.to_str().unwrap(),
        "--not-delivered-target",
        "checks",
    ]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(out(&o), "tools/queue/land.sh <- hosts/queue.nix:3");
    assert_eq!(
        String::from_utf8_lossy(&o.stderr).trim_end(),
        "buildinputs: 1 path(s) a delivered configuration reads are not in BUILD_INPUTS (deploy/inputs.sh): a change of them would publish nothing"
    );
    // undeclared, the check-only file is read like any other
    let o = t.run(&["--not-delivered-target", "checks"]);
    assert_eq!(
        out(&o),
        "tools/queue/land.sh <- hosts/queue.nix:3\ntools/queue/land.sh <- nix/checks.nix:1"
    );
}

#[test]
fn a_covered_read_passes() {
    let t = base("covered");
    t.list("tools/queue");
    let o = t.run(&["--not-delivered-target", "checks"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(o.stdout.is_empty() && o.stderr.is_empty());
}

#[test]
fn a_reference_to_a_declared_target_passes() {
    let t = base("target");
    t.list("tools/queue");
    t.write("hosts/check.nix", "{ z = ./../checks/x.nix; }\n");
    assert_eq!(
        t.run(&["--not-delivered-target", "checks"]).status.code(),
        Some(0)
    );
    // without the declaration the same read is uncovered
    let o = t.run(&[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).contains("checks/x.nix <- hosts/check.nix:1"));
}

#[test]
fn a_missing_list_exits_2() {
    let t = base("missing");
    t.write("deploy/inputs.sh", "#!/bin/sh\n");
    let o = t.run(&[]);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&o.stderr).trim_end(),
        "buildinputs: BUILD_INPUTS not found in inputs.sh"
    );
}

#[test]
fn an_unreadable_list_file_exits_1_as_the_old_tool_did() {
    let t = Tree::new("nolist");
    assert_eq!(t.run(&[]).status.code(), Some(1));
}

#[test]
fn arguments_are_checked() {
    let t = Tree::new("args");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_buildinputs"))
            .args(args)
            .arg(&t.0)
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(run(&[]), Some(2));
    assert_eq!(run(&["--inputs-from", "nocolon"]), Some(2));
    assert_eq!(run(&["--bogus"]), Some(2));
    assert_eq!(
        Command::new(env!("CARGO_BIN_EXE_buildinputs"))
            .arg("--inputs-from")
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn a_multi_line_list_and_crlf_files_are_read() {
    let t = Tree::new("multiline");
    t.write(
        "deploy/inputs.sh",
        "# BUILD_INPUTS=\"nothing\"\r\nBUILD_INPUTS=\"hosts\r\n  nix deploy\ntools/queue\"\r\n",
    );
    t.write("tools/queue/land.sh", "");
    t.write(
        "hosts/a.nix",
        "x = ../tools/queue/land.sh;\r\ny = ../tools/queue/land.sh;\r",
    );
    let o = t.run(&[]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
}

#[test]
fn a_nix_file_that_is_not_utf8_is_read_lossily() {
    let t = base("lossy");
    t.list("");
    fs::write(
        t.0.join("hosts/bytes.nix"),
        b"\xff\xfe x = ../tools/queue/land.sh;\n",
    )
    .unwrap();
    let o = t.run(&["--not-delivered", "/dev/null"]);
    assert!(
        out(&o).contains("tools/queue/land.sh <- hosts/bytes.nix:1"),
        "{}",
        out(&o)
    );
}
