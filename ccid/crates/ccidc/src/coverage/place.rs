//! Where the instrumented code is built.
//!
//! A compile cache keys instrumented code by the path of its target directory, so the path is the
//! same on every run of one repository and job, below the cache root that also holds the derived
//! target directories of `ccid check`. Only the path lasts: the directory is emptied before a run
//! and after it, so no profile, object or report of an earlier run counts. It is held by one run at
//! a time; a second run at the same time takes the next instance. Without a cache root, and
//! elsewhere than unix (the pool and its lock are unix only), it is a new directory every time.

use super::{private_target_parent, variable};
#[cfg(unix)]
use ccidl::failure;
use ccidl::{Environment, Result};
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::fs;
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) enum Place {
    #[cfg(unix)]
    Lasting {
        path: PathBuf,
        _lock: ccidb::cache::TargetLock,
    },
    Fresh(tempfile::TempDir),
}

impl Place {
    /// The empty place for the `kind` of execution in the repository at `root`.
    pub(super) fn open(root: &Path, environment: &Environment, kind: &str) -> Result<Self> {
        #[cfg(unix)]
        {
            let rooted = ["CI_CACHE_ROOT", "CARGO_HOME", "HOME", "USERPROFILE"]
                .iter()
                .any(|name| variable(environment, name).is_some());
            if rooted {
                return lasting(root, environment, kind);
            }
            eprintln!(
                "ccid coverage run: no CI_CACHE_ROOT, CARGO_HOME or HOME: building in a new directory, nothing compiled can be reused"
            );
        }
        let _ = kind;
        let temporary =
            variable(environment, "TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let parent = private_target_parent(&temporary, root)?;
        Ok(Self::Fresh(
            tempfile::Builder::new()
                .prefix("ccid-coverage-")
                .tempdir_in(parent)?,
        ))
    }

    pub(super) fn path(&self) -> &Path {
        match self {
            #[cfg(unix)]
            Self::Lasting { path, .. } => path,
            Self::Fresh(directory) => directory.path(),
        }
    }

    /// Remove what was built; a lasting place and its lock stay.
    pub(super) fn close(self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Lasting { path, .. } => empty(&path),
            Self::Fresh(directory) => directory.close(),
        }
    }
}

#[cfg(unix)]
fn lasting(root: &Path, environment: &Environment, kind: &str) -> Result<Place> {
    use ccidb::cache::{lock_target_pool, repository_identity, target_directory};

    let job = ["GITHUB_JOB", "CI_JOB_NAME"]
        .iter()
        .find_map(|name| variable(environment, name))
        .map_or_else(String::new, |job| job.to_string_lossy().into_owned());
    // An origin that names no forge, such as a directory, is this checkout's own.
    let repository = repository_identity(root, environment, false)
        .unwrap_or_else(|_| format!("local:{}", root.display()));
    let identity = format!("{repository}/coverage-{kind}-{job}");
    let mut own = environment.clone();
    for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"] {
        own.remove(OsStr::new(name));
    }
    let base = target_directory(root, &identity, &own)?;
    // Refused before anything is created, and again once links are resolved.
    if base.starts_with(root) {
        return Err(failure(format!(
            "unsafe coverage target: {} is inside {}",
            base.display(),
            root.display()
        )));
    }
    let (path, lock, _) = lock_target_pool(&base)?;
    let path = private_target_parent(&path, root)?;
    // Whatever a killed run left must not count in this one.
    empty(&path)?;
    Ok(Place::Lasting { path, _lock: lock })
}

/// Everything but `.ccid`, where the lock is; a link is removed and never followed.
#[cfg(unix)]
fn empty(path: &Path) -> io::Result<()> {
    use ccidb::cache::remove_owned_tree;

    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_name() == ".ccid" {
            // What a cut-off build of an earlier boot left aside goes too.
            let aside = entry.path().join("cut-off");
            if aside.exists() {
                remove_owned_tree(&aside)?;
            }
        } else if entry.file_type()?.is_dir() {
            remove_owned_tree(&entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}
