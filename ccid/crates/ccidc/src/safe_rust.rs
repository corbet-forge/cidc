//! `ccid safe-rust`: no repository ships Rust with `unsafe` in it, and nobody adds it without saying so where
//! reviewers look.
//!
//! It runs no compiler. It takes every tracked `Cargo.toml` (so packages outside the main workspace count: fuzz targets,
//! test helpers, fixtures), asks `cargo metadata --no-deps --offline` for their crate roots, and reads the files:
//!
//! - each package sets `unsafe_code = "forbid"` in `[lints.rust]`, or takes it from `[workspace.lints.rust]`;
//! - each crate root has `#![forbid(unsafe_code)]`;
//! - no file allows the lint again.
//!
//! An exception is one `[[allow]]` entry per file in `.ci/safe-rust.toml`, with the reason. A package with an entry
//! says `deny` instead of `forbid` and `publish = false`, and the named file allows the lint at the item that needs it.
//! Mode `report` prints the findings and passes; `enforce` fails on any finding. See `docs/safe-rust.md`.

use crate::{failure, Result};
use clap::{Args, ValueEnum};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

/// `[safe_rust]` of `.ci/ccid.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// `report` (the default: prints, never fails) or `enforce`.
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mode() -> String {
    "report".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    /// Print the findings; always pass.
    Report,
    /// Fail on any finding.
    Enforce,
}

#[derive(Args, Debug)]
pub struct Options {
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// The committed exceptions, relative to the repository.
    #[arg(long, default_value = ".ci/safe-rust.toml")]
    pub allowlist: PathBuf,
    #[arg(long, value_enum, default_value = "report")]
    pub mode: Mode,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Allowlist {
    #[serde(default)]
    pub allow: Vec<Allow>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allow {
    pub package: String,
    /// Relative to the repository, with `/`.
    pub file: String,
    pub reason: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawAllowlist {
    #[serde(default)]
    allow: Vec<Allow>,
    /// Also accept `[[safe-rust.allow]]` in `.ci/safe-rust.toml`, matching the check's specification.
    #[serde(default, rename = "safe-rust")]
    safe_rust: Option<RawSection>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSection {
    #[serde(default)]
    allow: Vec<Allow>,
}

fn valid_relative_file(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
}

impl Allowlist {
    pub fn parse(text: &str) -> Result<Allowlist> {
        let raw: RawAllowlist = toml::from_str(text)
            .map_err(|error| failure(format!("the safe-rust exceptions: {error}")))?;
        let mut allow = raw.allow;
        if let Some(section) = raw.safe_rust {
            allow.extend(section.allow);
        }
        let mut files = BTreeSet::new();
        for entry in &allow {
            if [&entry.package, &entry.file, &entry.reason]
                .iter()
                .any(|field| field.trim().is_empty())
            {
                return Err(failure(
                    "the safe-rust exceptions: every entry needs a package, a file and a reason",
                ));
            }
            if !valid_relative_file(&entry.file) {
                return Err(failure(format!(
                    "the safe-rust exceptions: {:?} must be a repository-relative path with '/'",
                    entry.file
                )));
            }
            if !files.insert(&entry.file) {
                return Err(failure(format!(
                    "the safe-rust exceptions: {:?} has two entries",
                    entry.file
                )));
            }
        }
        Ok(Allowlist { allow })
    }
}

#[derive(Debug, Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Debug, Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    /// `Some([])` is `publish = false`.
    publish: Option<Vec<String>>,
    targets: Vec<Target>,
}

#[derive(Debug, Deserialize)]
struct Target {
    src_path: PathBuf,
}

fn tracked(repo: &Path) -> Result<Vec<String>> {
    let output = Command::new("git")
        .current_dir(repo)
        .args(["ls-files", "-z"])
        .output()
        .map_err(|error| failure(format!("git ls-files: {error}")))?;
    if !output.status.success() {
        return Err(failure(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    // A name that is not UTF-8 is `portable-paths`' business; cargo cannot name it either.
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter_map(|name| std::str::from_utf8(name).ok())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect())
}

/// `cargo metadata` of one manifest. `Ok(Err(..))` is cargo refusing this manifest (a finding); a cargo that cannot be
/// started is an error of the run. Nothing is downloaded: no dependencies are read, the network is off, and rustup is
/// told not to install a toolchain a `rust-toolchain` file names.
fn metadata(repo: &Path, manifest: &Path) -> Result<std::result::Result<Metadata, String>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(repo)
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(manifest)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .output()
        .map_err(|error| failure(format!("cargo metadata: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(2)
            .collect();
        return Ok(Err(lines.join(" ")));
    }
    serde_json::from_slice(&output.stdout)
        .map(Ok)
        .map_err(|error| failure(format!("cargo metadata: {error}")))
}

/// The tokens of a Rust file: comments and string literals cannot pose as attributes. `None` for a file that is not
/// Rust (a template): no compiler takes it either.
fn tokens(text: &str) -> Option<Vec<TokenTree>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // A shebang is not a token; `#![` on the first line is an attribute.
    let text = match text.strip_prefix("#!") {
        Some(rest) if !rest.trim_start().starts_with('[') => {
            rest.find('\n').map_or("", |end| &rest[end..])
        }
        _ => text,
    };
    text.parse::<TokenStream>()
        .ok()
        .map(|stream| stream.into_iter().collect())
}

/// Whether a parenthesized lint list `(a, b, reason = "...")` names the bare `unsafe_code` lint
/// (not a tool-qualified path such as `clippy::unsafe_code`).
fn names_unsafe_code(lints: TokenStream) -> bool {
    let tokens: Vec<TokenTree> = lints.into_iter().collect();
    tokens
        .split(|token| matches!(token, TokenTree::Punct(punct) if punct.as_char() == ','))
        .any(|item| matches!(item, [TokenTree::Ident(ident)] if ident == "unsafe_code"))
}

/// Whether `attribute` begins with `level(..)` naming `unsafe_code` at one of `levels`.
/// When `exact` is true, nothing may trail after `level(..)`.
fn sets_unsafe_code(attribute: &[TokenTree], levels: &[&str], exact: bool) -> bool {
    match attribute {
        [TokenTree::Ident(level), TokenTree::Group(lints), rest @ ..]
            if (!exact || rest.is_empty())
                && lints.delimiter() == Delimiter::Parenthesis
                && levels.iter().any(|name| level == name) =>
        {
            names_unsafe_code(lints.stream())
        }
        _ => false,
    }
}

/// An inner `#![forbid(unsafe_code)]` (or `deny` too, where `levels` says so) at the top of a crate root. One behind
/// `cfg_attr` holds only sometimes and does not count.
fn root_says(tokens: &[TokenTree], levels: &[&str]) -> bool {
    tokens.windows(3).any(|three| {
        matches!(three, [TokenTree::Punct(hash), TokenTree::Punct(bang), TokenTree::Group(body)]
            if hash.as_char() == '#'
                && bang.as_char() == '!'
                && body.delimiter() == Delimiter::Bracket
                && sets_unsafe_code(&body.stream().into_iter().collect::<Vec<_>>(), levels, true))
    })
}

/// Whether any attribute of the file, at any depth (items, `cfg_attr`, macro bodies), lowers the lint again.
fn allows_unsafe(tokens: &[TokenTree]) -> bool {
    fn lowered(stream: TokenStream) -> bool {
        let tokens: Vec<TokenTree> = stream.into_iter().collect();
        (0..tokens.len()).any(|at| {
            sets_unsafe_code(&tokens[at..], &["allow", "expect", "warn"], false)
                || matches!(&tokens[at], TokenTree::Group(group) if lowered(group.stream()))
        })
    }
    tokens.iter().enumerate().any(|(at, token)| {
        let TokenTree::Group(group) = token else {
            return false;
        };
        let before = |back: usize, sign: char| {
            at >= back
                && matches!(&tokens[at - back], TokenTree::Punct(punct) if punct.as_char() == sign)
        };
        if group.delimiter() == Delimiter::Bracket
            && (before(1, '#') || (before(1, '!') && before(2, '#')))
        {
            lowered(group.stream())
        } else {
            allows_unsafe(&group.stream().into_iter().collect::<Vec<_>>())
        }
    })
}

/// `unsafe_code` of a `[lints.rust]` table: a level, or `{ level = .. }`.
fn level(lints: Option<&toml::Value>) -> Option<&str> {
    let lint = lints?.get("rust")?.get("unsafe_code")?;
    lint.as_str()
        .or_else(|| lint.get("level").and_then(toml::Value::as_str))
}

fn read_toml(path: &Path) -> Result<toml::Value> {
    let text = fs::read_to_string(path)
        .map_err(|error| failure(format!("{}: {error}", path.display())))?;
    toml::from_str::<toml::Table>(&text)
        .map(toml::Value::Table)
        .map_err(|error| failure(format!("{}: {error}", path.display())))
}

fn declared_level(package: &Package, workspace_root: &Path) -> Result<Option<String>> {
    let manifest = read_toml(&package.manifest_path)?;
    let lints = manifest.get("lints");
    let inherited = lints
        .and_then(|lints| lints.get("workspace"))
        .and_then(toml::Value::as_bool)
        == Some(true);
    if inherited {
        let root = read_toml(&workspace_root.join("Cargo.toml"))?;
        let lints = root
            .get("workspace")
            .and_then(|workspace| workspace.get("lints"));
        Ok(level(lints).map(str::to_owned))
    } else {
        Ok(level(lints).map(str::to_owned))
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub package: String,
    pub file: String,
    pub what: String,
}

/// What the check saw: the findings and how much it looked at.
#[derive(Debug, Default)]
pub struct Judgement {
    pub findings: BTreeSet<Finding>,
    pub packages: usize,
    /// Entries of the exceptions that no file needs.
    pub unused: Vec<String>,
}

pub fn judge(repo: &Path, list: &Allowlist) -> Result<Judgement> {
    let files = tracked(repo)?;
    let repo = repo
        .canonicalize()
        .map_err(|error| failure(format!("{}: {error}", repo.display())))?;
    let relative = |path: &Path| {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        path.strip_prefix(&repo)
            .unwrap_or(&path)
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    };
    let mut out = Judgement::default();
    let finding = |findings: &mut BTreeSet<Finding>, package: &str, file: &str, what: &str| {
        findings.insert(Finding {
            package: package.to_owned(),
            file: file.to_owned(),
            what: what.to_owned(),
        });
    };

    // Shallowest first: a workspace's manifest names its members, which then need no question of their own.
    let mut manifests: Vec<&String> = files
        .iter()
        .filter(|file| file.as_str() == "Cargo.toml" || file.ends_with("/Cargo.toml"))
        .collect();
    manifests.sort_by_key(|file| (file.matches('/').count(), file.as_str()));
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut packages: Vec<(Package, PathBuf)> = Vec::new();
    for manifest in manifests {
        if seen.contains(manifest) || !repo.join(manifest).is_file() {
            continue;
        }
        match metadata(&repo, Path::new(manifest))? {
            Ok(found) => {
                for package in found.packages {
                    if seen.insert(relative(&package.manifest_path)) {
                        packages.push((package, found.workspace_root.clone()));
                    }
                }
            }
            Err(error) => finding(
                &mut out.findings,
                "?",
                manifest,
                &format!("cargo metadata cannot read it: {error}"),
            ),
        }
    }
    out.packages = packages.len();

    struct PackageInfo<'a> {
        package: &'a Package,
        workspace_root: &'a Path,
        manifest: String,
        folder: String,
        targets: Vec<String>,
    }

    let infos: Vec<PackageInfo<'_>> = packages
        .iter()
        .map(|(package, workspace_root)| {
            let manifest = relative(&package.manifest_path);
            let folder = manifest.strip_suffix("Cargo.toml").unwrap_or("").to_owned();
            let targets = package
                .targets
                .iter()
                .map(|target| relative(&target.src_path))
                .collect();
            PackageInfo {
                package,
                workspace_root,
                manifest,
                folder,
                targets,
            }
        })
        .collect();

    // Which package(s) own a repo-relative file: exact target src_path first, else the deepest package directory.
    let owner_indices = |file: &str| -> Vec<usize> {
        let direct: Vec<usize> = infos
            .iter()
            .enumerate()
            .filter_map(|(i, info)| info.targets.iter().any(|t| t == file).then_some(i))
            .collect();
        if !direct.is_empty() {
            return direct;
        }
        let best = infos
            .iter()
            .filter(|info| file.starts_with(&info.folder))
            .map(|info| info.folder.len())
            .max();
        let Some(best) = best else {
            return Vec::new();
        };
        infos
            .iter()
            .enumerate()
            .filter_map(|(i, info)| {
                (file.starts_with(&info.folder) && info.folder.len() == best).then_some(i)
            })
            .collect()
    };

    // Match each exception entry to the package that actually owns its file.
    let mut excepted: BTreeMap<&str, usize> = BTreeMap::new();
    let mut excepted_packages: BTreeSet<usize> = BTreeSet::new();
    for entry in &list.allow {
        if !infos.iter().any(|info| info.package.name == entry.package) {
            finding(
                &mut out.findings,
                &entry.package,
                ".ci/safe-rust.toml",
                "an entry names a package the repository does not have",
            );
            continue;
        }
        let owners = owner_indices(&entry.file);
        if let Some(&index) = owners
            .iter()
            .find(|&&i| infos[i].package.name == entry.package)
        {
            excepted.insert(entry.file.as_str(), index);
            excepted_packages.insert(index);
        } else if let Some(&other) = owners.first() {
            finding(
                &mut out.findings,
                &entry.package,
                &entry.file,
                &format!(
                    "an [[allow]] entry names package {:?}, but the file belongs to {:?}",
                    entry.package, infos[other].package.name
                ),
            );
        } else {
            finding(
                &mut out.findings,
                &entry.package,
                &entry.file,
                &format!(
                    "an [[allow]] entry names package {:?}, but the file does not belong to it",
                    entry.package
                ),
            );
        }
    }

    for (index, info) in infos.iter().enumerate() {
        let package = info.package;
        let name = package.name.as_str();
        let manifest = info.manifest.as_str();
        let has_entry = excepted_packages.contains(&index);
        match (
            declared_level(package, info.workspace_root)?.as_deref(),
            has_entry,
        ) {
            (Some("forbid"), false) | (Some("deny"), true) => {}
            (Some("deny"), false) => finding(
                &mut out.findings,
                name,
                manifest,
                "unsafe_code is \"deny\" but no [[allow]] entry of .ci/safe-rust.toml names it",
            ),
            (_, true) => finding(
                &mut out.findings,
                name,
                manifest,
                "has an [[allow]] entry, so unsafe_code must be \"deny\"",
            ),
            (_, false) => finding(
                &mut out.findings,
                name,
                manifest,
                "missing lint unsafe_code = \"forbid\"",
            ),
        }
        if has_entry && package.publish.as_ref().is_none_or(|to| !to.is_empty()) {
            finding(
                &mut out.findings,
                name,
                manifest,
                "a package with an [[allow]] entry must say publish = false",
            );
        }
        // A root of a package with an exception may include the excepted file, which `forbid` would not let allow.
        let levels: &[&str] = if has_entry {
            &["forbid", "deny"]
        } else {
            &["forbid"]
        };
        for (target, file) in package.targets.iter().zip(&info.targets) {
            let says = fs::read_to_string(&target.src_path)
                .ok()
                .and_then(|text| tokens(&text))
                .is_some_and(|tokens| root_says(&tokens, levels));
            if !says {
                finding(
                    &mut out.findings,
                    name,
                    file,
                    "missing #![forbid(unsafe_code)]",
                );
            }
        }
    }

    let mut used = BTreeSet::new();
    for file in files.iter().filter(|file| file.ends_with(".rs")) {
        let Ok(text) = fs::read_to_string(repo.join(file)) else {
            continue;
        };
        // Cheap first: most files never name the lint.
        if !text.contains("unsafe_code") || !tokens(&text).is_some_and(|t| allows_unsafe(&t)) {
            continue;
        }
        let owners = owner_indices(file);
        if excepted
            .get(file.as_str())
            .is_some_and(|index| owners.contains(index))
        {
            used.insert(file.as_str());
        } else {
            let package = owners
                .first()
                .map_or("?", |&index| infos[index].package.name.as_str());
            finding(
                &mut out.findings,
                package,
                file,
                "allows unsafe_code but no [[allow]] entry names the file",
            );
        }
    }
    out.unused = list
        .allow
        .iter()
        .filter(|entry| !used.contains(entry.file.as_str()))
        .map(|entry| entry.file.clone())
        .collect();
    Ok(out)
}

pub fn run(options: &Options) -> Result<u8> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run_to(options, &mut stdout, &mut stderr)
}

fn run_to(options: &Options, stdout: &mut impl Write, stderr: &mut impl Write) -> Result<u8> {
    let list = match fs::read_to_string(options.repo.join(&options.allowlist)) {
        Ok(text) => Allowlist::parse(&text)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Allowlist::default(),
        Err(error) => return Err(failure(format!("the safe-rust exceptions: {error}"))),
    };
    let judged = judge(&options.repo, &list)?;
    for finding in &judged.findings {
        writeln!(
            stdout,
            "safe-rust: {}: {}: {}",
            finding.package, finding.file, finding.what
        )?;
    }
    for file in &judged.unused {
        writeln!(
            stderr,
            "safe-rust: note: the entry for {file:?} matches no file that allows unsafe_code"
        )?;
    }
    let mode = match options.mode {
        Mode::Report => "report",
        Mode::Enforce => "enforce",
    };
    if judged.packages == 0 && judged.findings.is_empty() {
        writeln!(stdout, "safe-rust: no Rust packages ({mode} mode)")?;
    } else {
        writeln!(
            stdout,
            "safe-rust: {} package(s) checked, {} finding(s), {} exception(s) ({mode} mode)",
            judged.packages,
            judged.findings.len(),
            list.allow.len(),
        )?;
    }
    Ok(u8::from(
        options.mode == Mode::Enforce && !judged.findings.is_empty(),
    ))
}

#[cfg(test)]
mod tests;
