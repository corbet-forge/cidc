//! What ccid ends on its own: a command that stands still. No time limit of ccid's own exists; a run ends only when, for
//! [`QUIET`], nothing moved in the whole process tree of a command: no output, no processor time, no file traffic. A tree
//! that waits (for a lock, a slot, memory) does not stand still, and neither does one with a thread that wants a processor
//! (state `R`): on a full machine a working process can gain no tick for a long while. A thread in a wait on the disk
//! (`D`) is not taken for working, as a dead mount would hold it for ever. A loop that burns processor time is never ended
//! here.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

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

pub struct Watch {
    quiet: Duration,
    since: Instant,
    looked: Instant,
    cpu: u64,
    bytes: u64,
}

impl Watch {
    pub fn new(quiet: Duration) -> Self {
        Self {
            quiet,
            since: Instant::now(),
            looked: Instant::now(),
            cpu: 0,
            bytes: 0,
        }
    }

    /// Something was written, or a wait ended.
    pub fn moved(&mut self) {
        self.since = Instant::now();
    }

    /// Look at the process tree below `leader`, now and then. `Some` once nothing has moved for the whole time. Where
    /// the processes cannot be read (no `/proc`) nothing is ever said to stand still.
    pub fn look(&mut self, leader: u32) -> Option<Stuck> {
        let every = (self.quiet / 30).max(Duration::from_millis(100));
        if self.looked.elapsed() < every {
            return None;
        }
        self.looked = Instant::now();
        let tree = tree::read(leader)?;
        self.judge(tree)
    }

    /// One reading of the tree against what was seen before.
    fn judge(&mut self, tree: tree::Tree) -> Option<Stuck> {
        #[cfg(target_os = "linux")]
        let moved = tree.waiting
            || tree.runnable
            || tree.cpu > self.cpu.saturating_add(CPU_TICKS)
            || tree.bytes.abs_diff(self.bytes) >= FILE_BYTES;
        #[cfg(not(target_os = "linux"))]
        let moved = true;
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
        /// Some thread runs or waits for a processor.
        pub(super) runnable: bool,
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
            runnable: false,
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
                tree.runnable = tree.runnable || has_runnable_thread(proc, pid);
            }
            listed.push(format!("{} ({pid})", process.name));
        }
        tree.processes = listed.join(", ");
        Some(tree)
    }

    #[cfg(target_os = "linux")]
    fn has_runnable_thread(proc: &std::path::Path, pid: u32) -> bool {
        std::fs::read_dir(proc.join(format!("{pid}/task")))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|thread| std::fs::read_to_string(thread.path().join("stat")).ok())
            .any(|stat| {
                stat.rsplit_once(')')
                    .is_some_and(|(_, rest)| rest.split_whitespace().next() == Some("R"))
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

    /// Made-up readings: one process with a second thread, no tick and no byte gained over the whole quiet time.
    #[test]
    fn a_thread_that_wants_a_processor_is_moving_and_one_that_sleeps_or_waits_on_the_disk_is_not() {
        let proc = tempfile::tempdir().unwrap();
        let stat = |state: &str| format!("7 (a) R) {state} 1 7 0 0 0 0 0 0 0 3 0 0 0 20 0 2 0 1");
        for (name, state) in [("7/stat", "S"), ("7/task/7/stat", "S")] {
            let path = proc.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, stat(state)).unwrap();
        }
        let thread = proc.path().join("7/task/8");
        std::fs::create_dir_all(&thread).unwrap();
        for (state, moving) in [("R", true), ("S", false), ("D", false)] {
            std::fs::write(thread.join("stat"), stat(state)).unwrap();
            let read = || {
                let mut tree = tree::read_below(proc.path(), 7).unwrap();
                // A wait of this test process (another test's) is not what is tested here.
                tree.waiting = false;
                tree
            };
            let mut watch = Watch::new(Duration::ZERO);
            // The first reading only learns what is there.
            watch.judge(read());
            assert_eq!(watch.judge(read()).is_none(), moving, "{state}");
        }
    }
}
