//! What ccid ends on its own: a command that stands still. No time limit of ccid's own exists; a run ends only when, for
//! [`QUIET`], nothing moved in the whole process tree of a command: no output, no processor time, no file traffic. A tree
//! that waits (for a lock, a slot, memory) does not stand still, and neither does one with a thread that wants a processor
//! (state `R`) at two looks in a row: on a full machine a working process can gain no tick for a long while. Once is not
//! enough, as a standing tree with a small poller is caught in `R` by chance now and then. A thread in a wait on the disk
//! (`D`) is not taken for working, as a dead mount would hold it for ever. A loop that burns processor time is never ended
//! here. Where `/proc` does not show file traffic or lock waits (a Linux jail on FreeBSD), nothing is ended: a command
//! that waits for a lock or copies files would look like one that stands still.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::path::Path;
use std::time::{Duration, Instant};

/// How long nothing may move.
pub const QUIET: Duration = Duration::from_secs(900);
/// Below this much in [`QUIET`] a process tree counts as not moving: timers and pollers of idle programs stay under it.
#[cfg(target_os = "linux")]
const CPU_TICKS: u64 = 100;
#[cfg(target_os = "linux")]
const FILE_BYTES: u64 = 64 * 1024;

/// What stood still: the processes that were there, as `name (pid)`.
pub struct Stuck {
    pub processes: String,
    pub quiet: Duration,
}

/// What a run on a system without the watch says once, before its first command: nothing there ends a command that
/// stands still, and the run does not pretend that something does. `proc` is where the processes are shown: the watch
/// needs the file traffic (`self/io`) and the lock waits (`locks`) in it, which FreeBSD's `linprocfs` does not have.
pub fn unwatched(system: &str, proc: &Path) -> Option<String> {
    let why = if system != "linux" {
        format!("on {system}")
    } else if !(proc.join("self/io").exists() && proc.join("locks").exists()) {
        "here (/proc shows no file traffic or no lock waits)".to_owned()
    } else {
        return None;
    };
    Some(format!(
        "ccid: a command that stands still cannot be watched {why}: nothing of ccid's ends it here"
    ))
}

/// Whether a command that stands still is seen, and ended, on this machine.
pub fn watched() -> bool {
    unwatched(std::env::consts::OS, Path::new("/proc")).is_none()
}

/// Say [`unwatched`] for this system, once a process.
pub fn say_unwatched() {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        if let Some(notice) = unwatched(std::env::consts::OS, Path::new("/proc")) {
            eprintln!("{notice}");
        }
    });
}

pub struct Watch {
    quiet: Duration,
    since: Instant,
    looked: Instant,
    cpu: u64,
    bytes: u64,
    /// The threads that wanted a processor at the last look.
    runnable: std::collections::BTreeSet<u32>,
}

impl Watch {
    pub fn new(quiet: Duration) -> Self {
        Self {
            quiet,
            since: Instant::now(),
            looked: Instant::now(),
            cpu: 0,
            bytes: 0,
            runnable: std::collections::BTreeSet::new(),
        }
    }

    /// Something was written, or a wait ended.
    pub fn moved(&mut self) {
        self.since = Instant::now();
    }

    /// Look at the process tree below `leader`, now and then. `Some` once nothing has moved for the whole time. Where
    /// the processes cannot be read, or not all of what tells that they move ([`unwatched`]), nothing is ever said to
    /// stand still.
    pub fn look(&mut self, leader: u32) -> Option<Stuck> {
        let every = (self.quiet / 30).max(Duration::from_millis(100));
        if self.looked.elapsed() < every {
            return None;
        }
        self.looked = Instant::now();
        if !watched() {
            return None;
        }
        let tree = tree::read(leader)?;
        self.judge(tree)
    }

    /// One reading of the tree against what was seen before.
    fn judge(&mut self, tree: tree::Tree) -> Option<Stuck> {
        #[cfg(target_os = "linux")]
        let still_runnable = !self.runnable.is_disjoint(&tree.runnable);
        #[cfg(target_os = "linux")]
        let moved = tree.waiting
            || still_runnable
            || tree.cpu > self.cpu.saturating_add(CPU_TICKS)
            || tree.bytes.abs_diff(self.bytes) >= FILE_BYTES;
        #[cfg(not(target_os = "linux"))]
        let moved = true;
        self.runnable = tree.runnable;
        if moved {
            self.cpu = tree.cpu;
            self.bytes = tree.bytes;
            self.since = Instant::now();
            return None;
        }
        // Processes that left took their time with them: count from what is there.
        self.cpu = self.cpu.min(tree.cpu);
        (self.since.elapsed() >= self.quiet).then(|| Stuck {
            processes: tree.processes,
            quiet: self.since.elapsed(),
        })
    }
}

mod tree {
    pub(super) struct Tree {
        /// Processor time in clock ticks, of the processes and of the ones they have waited for.
        pub(super) cpu: u64,
        /// Bytes the processes have read and written.
        pub(super) bytes: u64,
        pub(super) waiting: bool,
        /// The threads that run or wait for a processor.
        pub(super) runnable: std::collections::BTreeSet<u32>,
        pub(super) processes: String,
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn read(_leader: u32) -> Option<Tree> {
        None
    }

    #[cfg(target_os = "linux")]
    pub(super) fn read(leader: u32) -> Option<Tree> {
        read_below(std::path::Path::new("/proc"), leader)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn read_below(proc: &std::path::Path, leader: u32) -> Option<Tree> {
        use std::collections::{BTreeMap, BTreeSet};
        struct Process {
            name: String,
            parent: u32,
            group: u32,
            own: u64,
            waited: u64,
        }
        let processes: BTreeMap<u32, Process> = std::fs::read_dir(proc)
            .ok()?
            .filter_map(|entry| {
                let pid: u32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
                let stat = std::fs::read_to_string(proc.join(format!("{pid}/stat"))).ok()?;
                let (head, tail) = stat.rsplit_once(')')?;
                let name = head.split_once('(')?.1.to_owned();
                // After the name: state, parent, group, and as fields 14 to 17 of the file the four times.
                let fields: Vec<&str> = tail.split_whitespace().collect();
                let number = |index: usize| fields.get(index)?.parse::<u64>().ok();
                Some((
                    pid,
                    Process {
                        name,
                        parent: u32::try_from(number(1)?).ok()?,
                        group: u32::try_from(number(2)?).ok()?,
                        own: number(11)? + number(12)?,
                        waited: number(13)? + number(14)?,
                    },
                ))
            })
            .collect();
        let below = |mut pid: u32| {
            for _ in 0..processes.len() {
                let Some(process) = processes.get(&pid) else {
                    return false;
                };
                if pid == leader || process.group == leader {
                    return true;
                }
                pid = process.parent;
            }
            false
        };
        let ours: BTreeSet<u32> = processes
            .keys()
            .copied()
            .filter(|&pid| below(pid))
            .collect();
        let parents: BTreeSet<u32> = ours.iter().map(|pid| processes[pid].parent).collect();
        let blocked = blocked_on_locks(proc);
        let mut tree = Tree {
            cpu: 0,
            bytes: 0,
            waiting: crate::wait::waiting_here(),
            runnable: BTreeSet::new(),
            processes: String::new(),
        };
        let mut listed = Vec::new();
        for pid in ours {
            let process = &processes[&pid];
            // `nix` hands its builds to a daemon outside this tree: its own standing still says nothing.
            tree.waiting |= process.name == crate::wait::WAITING_NAME
                || process.name == "nix"
                || process.name.starts_with("nix-")
                || blocked.contains(&pid);
            tree.cpu += process.waited;
            // A ccid that only watches over another command wakes all the time: that is not the command moving.
            if !(process.name == "ccid" && parents.contains(&pid)) {
                tree.cpu += process.own;
                tree.bytes += file_bytes(proc, pid);
                tree.runnable.extend(runnable_threads(proc, pid));
            }
            listed.push(format!("{} ({pid})", process.name));
        }
        tree.processes = listed.join(", ");
        Some(tree)
    }

    #[cfg(target_os = "linux")]
    fn runnable_threads(proc: &std::path::Path, pid: u32) -> impl Iterator<Item = u32> {
        std::fs::read_dir(proc.join(format!("{pid}/task")))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|thread| {
                let stat = std::fs::read_to_string(thread.path().join("stat")).ok()?;
                let (_, rest) = stat.rsplit_once(')')?;
                (rest.split_whitespace().next() == Some("R"))
                    .then(|| thread.file_name().to_str()?.parse().ok())?
            })
    }

    #[cfg(target_os = "linux")]
    fn file_bytes(proc: &std::path::Path, pid: u32) -> u64 {
        std::fs::read_to_string(proc.join(format!("{pid}/io")))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                line.strip_prefix("rchar: ")
                    .or_else(|| line.strip_prefix("wchar: "))
            })
            .filter_map(|value| value.parse::<u64>().ok())
            .sum()
    }

    /// The processes that wait for a file lock (`cargo`'s build folder, `flock`): `/proc/locks` marks them with `->`.
    #[cfg(target_os = "linux")]
    fn blocked_on_locks(proc: &std::path::Path) -> std::collections::BTreeSet<u32> {
        std::fs::read_to_string(proc.join("locks"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let _id = fields.next()?;
                (fields.next()? == "->").then_some(())?;
                fields.nth(3)?.parse().ok()
            })
            .collect()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// Made-up readings: one process with two more threads, no tick and no byte gained over the whole quiet time.
    #[test]
    fn a_thread_that_wants_a_processor_twice_in_a_row_is_moving() {
        let proc = tempfile::tempdir().unwrap();
        let stat = |state: &str| format!("7 (a) R) {state} 1 7 0 0 0 0 0 0 0 3 0 0 0 20 0 3 0 1");
        for name in ["7/stat", "7/task/7/stat", "7/task/8/stat", "7/task/9/stat"] {
            let path = proc.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, stat("S")).unwrap();
        }
        let set = |thread: u32, state: &str| {
            let path = proc.path().join(format!("7/task/{thread}/stat"));
            std::fs::write(path, stat(state)).unwrap();
        };
        let mut watch = Watch::new(Duration::ZERO);
        // Whether the tree was taken for standing still with threads 8 and 9 in these states.
        let mut stuck = |eight: &str, nine: &str| {
            set(8, eight);
            set(9, nine);
            let mut tree = tree::read_below(proc.path(), 7).unwrap();
            // A wait of this test process (another test's) is not what is tested here.
            tree.waiting = false;
            watch.judge(tree).is_some()
        };
        // The first reading only learns what is there.
        stuck("S", "S");
        // A poller caught now and then.
        for state in ["R", "S", "R", "S"] {
            assert!(stuck(state, "S"), "{state}");
        }
        // Two threads taking turns are not one that wants a processor all the time.
        assert!(stuck("R", "S"));
        assert!(stuck("S", "R"));
        // The same thread twice.
        assert!(!stuck("S", "R"));
        // Waiting on the disk is not wanting a processor.
        assert!(stuck("D", "S"));
        assert!(stuck("D", "S"));
    }
}

#[cfg(test)]
mod notice_tests {
    #[test]
    fn a_system_without_the_watch_is_told_and_linux_is_not() {
        let proc = tempfile::tempdir().unwrap();
        std::fs::create_dir(proc.path().join("self")).unwrap();
        // A Linux jail on FreeBSD: processes, but neither their file traffic nor the lock waits.
        for present in ["", "self/io", "locks"] {
            if !present.is_empty() {
                std::fs::write(proc.path().join(present), "").unwrap();
            }
            let notice = super::unwatched("linux", proc.path());
            assert_eq!(
                notice.is_some(),
                present != "locks",
                "{present}: {notice:?}"
            );
        }
        for system in ["macos", "windows", "freebsd"] {
            let notice = super::unwatched(system, proc.path()).unwrap();
            assert!(notice.contains(system), "{notice}");
        }
    }
}
