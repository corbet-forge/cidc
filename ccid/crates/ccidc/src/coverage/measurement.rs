//! A measurement kept apart from its judgement: the three reports of an execution whose tests all ran and passed, under a
//! key of everything that decides them. The floor files are not part of it, so a commit that only moves a floor is judged
//! over the stored reports and runs no test again. A store holds one measurement per target: the newest replaces it.

use super::{floor_paths::floor_file, variable, Target, REPORTS};
use crate::Environment;
use ccidl::notices::Notices;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The folder the measurements are kept in. Set by `ccid cached`, which also sets [`SOURCES`].
pub const STORE: &str = "CCID_COVERAGE_STORE";
/// The digest of the sources (without the floor files), the dependencies, the tools and the declared environment; with
/// [`ANEW`] behind it, nothing stored is read and what is measured replaces it.
pub const SOURCES: &str = "CCID_COVERAGE_SOURCES";

/// What a forced run puts behind [`SOURCES`].
pub const ANEW: &str = " anew";

/// The variable naming the file a skipping test appends to.
const SKIPS: &str = "CCID_SKIPS";

/// The repository's own path in a stored report: another checkout has another one.
const ROOT: &str = "@@ccid-repository-root@@";

/// The measurement of one run.
pub(super) struct Measurement {
    folder: PathBuf,
    /// Forced, or these floors judged it red before: a red from chance must not stay.
    anew: bool,
    /// The mark of a red judgement by the floors as they were before this run.
    red: PathBuf,
}

impl Measurement {
    /// `None` when nothing is shared (no store named) or a tool cannot say what it is: then the run measures.
    pub(super) fn of(
        environment: &Environment,
        root: &Path,
        target: Target,
        tools: &[&Path],
    ) -> Option<Self> {
        // Skipped tests are heard on unix only: elsewhere nothing is kept.
        if !cfg!(unix) {
            return None;
        }
        let store = PathBuf::from(variable(environment, STORE)?);
        let sources = variable(environment, SOURCES)?.into_string().ok()?;
        let (sources, forced) = match sources.strip_suffix(ANEW) {
            Some(sources) => (sources, true),
            None => (sources.as_str(), false),
        };
        let mut key = Sha256::new();
        let mut add = |part: &[u8]| {
            key.update((part.len() as u64).to_le_bytes());
            key.update(part);
        };
        add(sources.as_bytes());
        add(format!("{target:?}").as_bytes());
        // This binary: another ccid may run or read the reports another way.
        add(&fs::read(std::env::current_exe().ok()?).ok()?);
        let [rustc, cargo] = tools else { return None };
        for (program, arguments) in [
            (rustc, &["-vV"][..]),
            (cargo, &["-V"][..]),
            (cargo, &["llvm-cov", "--version"][..]),
        ] {
            let output = Command::new(program)
                .args(arguments)
                .current_dir(root)
                .env_clear()
                .envs(environment)
                .stdin(std::process::Stdio::null())
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            add(&output.stdout);
        }
        let folder = store
            .join(target.as_str())
            .join(hex::encode(key.finalize()));
        let mut floors = Sha256::new();
        for floor in [target, Target::Wasm] {
            let text = fs::read(floor_file(root, floor)).unwrap_or_default();
            floors.update((text.len() as u64).to_le_bytes());
            floors.update(text);
        }
        let red = folder.join(format!("red-{}", hex::encode(floors.finalize())));
        Some(Self {
            anew: forced || red.is_file(),
            folder,
            red,
        })
    }

    /// What the gates said of a measurement that is kept. A red one is measured anew by the next run over the same
    /// floors; other floors judge it as it is.
    pub(super) fn judged(&self, green: bool) {
        if !self.folder.is_dir() {
            return;
        }
        let written = if green {
            remove_beside(&self.folder, |name| name.starts_with("red-"));
            Ok(())
        } else {
            fs::write(&self.red, b"")
        };
        if let Err(error) = written {
            eprintln!("ccid coverage run: the red judgement was not noted: {error}");
        }
    }

    /// The name of the wasm execution's part: it names the browser and the programs around it too, which the native one
    /// does not use. What is not there is said so, and its arrival is a change.
    pub(super) fn wasm_part(environment: &Environment, root: &Path) -> String {
        let chrome = variable(environment, "CHROME_BIN").unwrap_or_else(|| "chromium".into());
        let mut key = Sha256::new();
        for program in [
            chrome,
            "chromedriver".into(),
            "wasm-bindgen-test-runner".into(),
            "node".into(),
        ] {
            let version = Command::new(program)
                .arg("--version")
                .current_dir(root)
                .env_clear()
                .envs(environment)
                .stdin(std::process::Stdio::null())
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map_or_else(|| b"absent".to_vec(), |output| output.stdout);
            key.update((version.len() as u64).to_le_bytes());
            key.update(version);
        }
        format!("wasm-{}", hex::encode(key.finalize()))
    }

    /// Put the stored reports of the execution `part` into `into`, naming `root`. `false`: there are none to take.
    pub(super) fn restore(&self, part: &str, root: &Path, into: &Path) -> bool {
        let stored = self.folder.join(part);
        // Measured anew: the old reports go at once. A run that keeps none of its own (a test skipped) must not leave
        // them to come back when its green judgement clears the red mark.
        if self.anew {
            let _ = fs::remove_dir_all(&stored);
        }
        let Some(root) = root.to_str().filter(|_| !self.anew) else {
            return false;
        };
        let mut reports = Vec::new();
        for name in REPORTS {
            match fs::read_to_string(stored.join(name)) {
                Ok(text) => reports.push((name, text.replace(ROOT, root))),
                Err(_) => return false,
            }
        }
        reports
            .into_iter()
            .all(|(name, text)| fs::write(into.join(name), text).is_ok())
    }

    /// Keep the reports in `from`. The caller saw every test run and pass. A store that cannot be written is said, never
    /// an error.
    pub(super) fn save(&self, part: &str, root: &Path, from: &Path) {
        if let Err(error) = self.write(part, root, from) {
            eprintln!("ccid coverage run: the measurement was not kept: {error}");
        }
    }

    fn write(&self, part: &str, root: &Path, from: &Path) -> std::io::Result<()> {
        let kept = self.folder.join(part);
        let Some(root) = root.to_str() else {
            return Ok(());
        };
        fs::create_dir_all(&self.folder)?;
        let staged = tempfile::Builder::new()
            .prefix(".part-")
            .tempdir_in(&self.folder)?;
        for name in REPORTS {
            let text = fs::read_to_string(from.join(name))?;
            fs::write(staged.path().join(name), text.replace(root, ROOT))?;
        }
        // Whole or not at all. A run beside this one may have kept it first.
        if kept.is_dir() {
            fs::remove_dir_all(&kept)?;
        }
        match fs::rename(staged.path(), &kept) {
            Err(error) if !kept.is_dir() => return Err(error),
            _ => {}
        }
        // What the newest one replaces: the measurement of other sources or tools, and of another browser.
        if let Some(own) = self.folder.file_name() {
            if let Some(slot) = self.folder.parent() {
                remove_beside(slot, |name| {
                    name.len() == 64
                        && name.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && OsStr::new(name) != own
                });
            }
        }
        if part.starts_with("wasm-") {
            remove_beside(&self.folder, |name| {
                name.starts_with("wasm-") && name != part
            });
        }
        Ok(())
    }
}

/// Remove the entries of `folder` that `gone` names. One that stays costs disk space only.
fn remove_beside(folder: &Path, gone: impl Fn(&str) -> bool) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(&gone) {
            let path = entry.path();
            if fs::remove_dir_all(&path).is_err() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// What the tests of one execution said about skipping: the lines of their output and the file they append to.
pub(super) struct Heard {
    pub(super) notices: Notices,
    file: Option<(PathBuf, Option<u64>)>,
}

impl Heard {
    pub(super) fn new(environment: &Environment) -> Self {
        let file = variable(environment, SKIPS).map(|path| {
            let path = PathBuf::from(path);
            let length = fs::metadata(&path).ok().map(|found| found.len());
            (path, length)
        });
        Self {
            notices: Notices::default(),
            file,
        }
    }

    /// Whether nothing says that a test was skipped; says why the measurement is not kept otherwise.
    pub(super) fn every_test_ran(&self) -> bool {
        let seen = self
            .notices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let written = self.file.as_ref().is_some_and(|(path, length)| {
            fs::metadata(path).ok().map(|found| found.len()) != *length
        });
        let ran = seen.lines.is_empty() && !seen.incomplete && !written;
        if !ran {
            eprintln!("ccid coverage run: the measurement is not kept: a test was skipped, or the run cannot say");
        }
        ran
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_measures_anew_and_keeps_nothing_leaves_no_old_report_behind() {
        let folder = tempfile::tempdir().unwrap();
        let reports = tempfile::tempdir().unwrap();
        for name in REPORTS {
            fs::write(reports.path().join(name), "old").unwrap();
        }
        let run = |anew: bool| Measurement {
            folder: folder.path().join("key"),
            anew,
            red: folder.path().join("key/red-floors"),
        };
        let root = reports.path();
        run(false).save("first", root, root);
        run(false).judged(false);
        // The next run over these floors measures anew, keeps nothing (a test skipped) and is green.
        let anew = run(true);
        assert!(!anew.restore("first", root, root));
        anew.judged(true);
        assert!(
            !run(false).restore("first", root, root),
            "the old reports came back"
        );
    }
}
