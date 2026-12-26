//! What ccid ends on its own: a command that stands still. No time limit of ccid's own exists; a run ends only when, for
//! [`QUIET`], nothing moved in the whole process tree of a command: no output, no processor time, no file traffic. A tree
//! that waits (for a lock, a slot, memory) does not stand still. A loop that burns processor time is never ended here.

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
        #[cfg(target_os = "linux")]
        let moved = tree.waiting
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
        pub(super) processes: String,
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn read(_leader: u32) -> Option<Tree> {
        None
    }

    #[cfg(target_os = "linux")]
    pub(super) fn read(leader: u32) -> Option<Tree> {
        use std::collections::{BTreeMap, BTreeSet};
        struct Process {
            name: String,
            parent: u32,
            group: u32,
            own: u64,
            waited: u64,
        }
        let processes: BTreeMap<u32, Process> = std::fs::read_dir("/proc")
            .ok()?
            .filter_map(|entry| {
                let pid: u32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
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
        let blocked = blocked_on_locks();
        let mut tree = Tree {
            cpu: 0,
            bytes: 0,
            waiting: crate::wait::waiting_here(),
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
                tree.bytes += file_bytes(pid);
            }
            listed.push(format!("{} ({pid})", process.name));
        }
        tree.processes = listed.join(", ");
        Some(tree)
    }

    #[cfg(target_os = "linux")]
    fn file_bytes(pid: u32) -> u64 {
        std::fs::read_to_string(format!("/proc/{pid}/io"))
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
    fn blocked_on_locks() -> std::collections::BTreeSet<u32> {
        std::fs::read_to_string("/proc/locks")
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
