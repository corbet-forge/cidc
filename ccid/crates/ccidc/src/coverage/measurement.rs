//! A measurement kept apart from its judgement: the three reports of an execution whose tests were all green, under a key
//! of everything that decides them. The floor files are not part of it, so a commit that only moves a floor is judged over
//! the stored reports and runs no test again.

use super::{variable, Target, REPORTS};
use crate::Environment;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The folder the measurements are kept in. Set by `ccid cached`, which also sets [`SOURCES`].
pub const STORE: &str = "CCID_COVERAGE_STORE";
/// The digest of the sources (without the floor files), the dependencies, the tools and the declared environment.
pub const SOURCES: &str = "CCID_COVERAGE_SOURCES";

/// The repository's own path in a stored report: another checkout has another one.
const ROOT: &str = "@@ccid-repository-root@@";

/// The measurement of one run.
pub(super) struct Measurement {
    folder: PathBuf,
}

impl Measurement {
    /// `None` when nothing is shared (no store named) or a tool cannot say what it is: then the run measures.
    pub(super) fn of(
        environment: &Environment,
        root: &Path,
        target: Target,
        tools: &[&Path],
    ) -> Option<Self> {
        let store = PathBuf::from(variable(environment, STORE)?);
        let sources = variable(environment, SOURCES)?;
        let mut key = Sha256::new();
        let mut add = |part: &[u8]| {
            key.update((part.len() as u64).to_le_bytes());
            key.update(part);
        };
        add(sources.to_string_lossy().as_bytes());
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
        Some(Self {
            folder: store.join(format!("{:x}", key.finalize())),
        })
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
        format!("wasm-{:x}", key.finalize())
    }

    /// Put the stored reports of the execution `part` into `into`, naming `root`. `false`: there are none.
    pub(super) fn restore(&self, part: &str, root: &Path, into: &Path) -> bool {
        let Some(root) = root.to_str() else {
            return false;
        };
        let stored = self.folder.join(part);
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

    /// Keep the reports in `from`. The caller saw every test pass. A store that cannot be written is said, never an error.
    pub(super) fn save(&self, part: &str, root: &Path, from: &Path) {
        if let Err(error) = self.write(part, root, from) {
            eprintln!("ccid coverage run: the measurement was not kept: {error}");
        }
    }

    fn write(&self, part: &str, root: &Path, from: &Path) -> std::io::Result<()> {
        let kept = self.folder.join(part);
        if kept.is_dir() {
            return Ok(());
        }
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
        match fs::rename(staged.path(), &kept) {
            Err(error) if !kept.is_dir() => Err(error),
            _ => Ok(()),
        }
    }
}
