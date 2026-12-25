//! Where the instrumented code is built.
//!
//! A compile cache keys instrumented code by the path of its target directory, so the path is the
//! same on every run of one repository and job, below the cache root that also holds the derived
//! target directories of `ccid check`. Only the path lasts: the directory is emptied before a run
//! and after it, so no profile, object or report of an earlier run counts. It is held by one run at
//! a time; a second run at the same time takes the next instance.

#[cfg(unix)]
pub(super) use unix::Place;

#[cfg(not(unix))]
pub(super) use other::Place;

#[cfg(unix)]
mod unix {
    use crate::coverage::{private_target_parent, variable};
    use ccidb::cache::{
        lock_target_pool, remove_owned_tree, repository_identity, target_directory, TargetLock,
    };
    use ccidl::{failure, Environment, Result};
    use std::{
        ffi::OsStr,
        fs, io,
        path::{Path, PathBuf},
    };

    pub(crate) struct Place {
        path: PathBuf,
        _lock: TargetLock,
    }

    impl Place {
        /// The empty place for the `kind` of execution in the repository at `root`.
        pub(crate) fn open(root: &Path, environment: &Environment, kind: &str) -> Result<Self> {
            let job = ["GITHUB_JOB", "CI_JOB_NAME"]
                .iter()
                .find_map(|name| variable(environment, name))
                .map_or_else(String::new, |job| job.to_string_lossy().into_owned());
            let identity = format!(
                "{}/coverage-{kind}-{job}",
                repository_identity(root, environment, false)?
            );
            let mut own = environment.clone();
            for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"] {
                own.remove(OsStr::new(name));
            }
            let base = target_directory(root, &identity, &own).map_err(|_| {
                failure("the coverage build needs a cache root: CI_CACHE_ROOT, CARGO_HOME or HOME")
            })?;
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
            Ok(Self { path, _lock: lock })
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }

        /// Remove what was built; the lock stays where it is.
        pub(crate) fn close(self) -> io::Result<()> {
            empty(&self.path)
        }
    }

    /// Everything but `.ccid`, where the lock is; a link is removed and never followed.
    fn empty(path: &Path) -> io::Result<()> {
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
}

#[cfg(not(unix))]
mod other {
    use crate::coverage::{private_target_parent, variable};
    use ccidl::{Environment, Result};
    use std::{
        io,
        path::{Path, PathBuf},
    };

    /// A new directory every run: the pool and its lock are unix only.
    pub(crate) struct Place(tempfile::TempDir);

    impl Place {
        pub(crate) fn open(root: &Path, environment: &Environment, _kind: &str) -> Result<Self> {
            let temporary =
                variable(environment, "TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
            let parent = private_target_parent(&temporary, root)?;
            Ok(Self(
                tempfile::Builder::new()
                    .prefix("ccid-coverage-")
                    .tempdir_in(parent)?,
            ))
        }

        pub(crate) fn path(&self) -> &Path {
            self.0.path()
        }

        pub(crate) fn close(self) -> io::Result<()> {
            self.0.close()
        }
    }
}
