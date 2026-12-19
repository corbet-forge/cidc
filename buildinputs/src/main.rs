//! `buildinputs [OPTIONS] [ROOT]`: see the library for what is checked.
//!
//! Exit 0: every path is covered. Exit 1: one line per uncovered path on stdout, a count line on stderr (also when a file cannot be
//! read). Exit 2: the list of build inputs is not in its file, or the arguments are wrong.

use buildinputs::{Check, read_list};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: buildinputs --inputs-from FILE:VAR [--not-delivered FILE] [--not-delivered-target PREFIX]... [ROOT]
  --inputs-from FILE:VAR        the file (relative to ROOT) and the shell variable VAR=\"...\" in it that lists the build inputs
  --not-delivered FILE          a file with one path per line: .nix files whose literals only feed checks (blank lines and # lines ignored)
  --not-delivered-target PREFIX a path prefix that is never part of a delivered configuration (repeatable)
  ROOT                          the repository tree to check (default: .)";

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(code) => ExitCode::from(code),
    }
}

fn fail<T>(code: u8, msg: &str) -> Result<T, u8> {
    eprintln!("{msg}");
    Err(code)
}

fn take(args: &mut impl Iterator<Item = String>, name: &str) -> Result<String, u8> {
    args.next().map_or_else(
        || fail(2, &format!("buildinputs: {name} needs a value\n{USAGE}")),
        Ok,
    )
}

fn run() -> Result<u8, u8> {
    let mut args = std::env::args().skip(1);
    let mut inputs_from: Option<String> = None;
    let mut exempt_files: Vec<String> = Vec::new();
    let mut targets: Vec<String> = Vec::new();
    let mut root: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--inputs-from" => inputs_from = Some(take(&mut args, &a)?),
            "--not-delivered" => exempt_files.push(take(&mut args, &a)?),
            "--not-delivered-target" => targets.push(take(&mut args, &a)?),
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(0);
            }
            s if s.starts_with("--") => {
                return fail(2, &format!("buildinputs: unknown option {s}\n{USAGE}"));
            }
            _ if root.is_none() => root = Some(a),
            _ => return fail(2, &format!("buildinputs: more than one ROOT\n{USAGE}")),
        }
    }
    let Some(spec) = inputs_from else {
        return fail(
            2,
            &format!("buildinputs: --inputs-from is required\n{USAGE}"),
        );
    };
    let Some((list_file, var)) = spec.rsplit_once(':') else {
        return fail(
            2,
            &format!("buildinputs: --inputs-from wants FILE:VAR, got {spec}\n{USAGE}"),
        );
    };
    let root = root.unwrap_or_else(|| ".".to_string());
    let root = Path::new(&root);

    let text = match std::fs::read(root.join(list_file)).map(String::from_utf8) {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return fail(1, &format!("buildinputs: cannot read {list_file}: {e}")),
        Err(e) => return fail(1, &format!("buildinputs: cannot read {list_file}: {e}")),
    };
    let Some(built) = read_list(&text, var) else {
        let base = list_file.rsplit('/').next().unwrap_or(list_file);
        return fail(2, &format!("buildinputs: {var} not found in {base}"));
    };

    let mut not_delivered = Vec::new();
    for f in &exempt_files {
        match std::fs::read_to_string(f) {
            Ok(t) => not_delivered.extend(
                t.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(str::to_string),
            ),
            Err(e) => return fail(2, &format!("buildinputs: cannot read {f}: {e}")),
        }
    }

    let check = Check {
        root,
        built: &built,
        not_delivered: &not_delivered,
        not_delivered_targets: &targets,
    };
    let bad = match check.run() {
        Ok(b) => b,
        Err(e) => return fail(1, &format!("buildinputs: {e}")),
    };
    for b in &bad {
        println!("{b}");
    }
    if bad.is_empty() {
        return Ok(0);
    }
    eprintln!(
        "buildinputs: {} path(s) a delivered configuration reads are not in {var} ({list_file}): a change of them would publish nothing",
        bad.len()
    );
    Ok(1)
}
