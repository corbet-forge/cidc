//! What a run waited for, told apart from what it worked (`docs/execution.md`, "Waiting").
//!
//! Every wait ccid knows is entered here with its cause. The ledger is per thread: ccid runs its checks on one
//! thread, and unit tests do not see each other's waits.
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

/// Seconds waited by cause.
pub type Ledger = BTreeMap<String, Duration>;

/// A file the top process of a job names; every `ccid check` below it appends its waits there.
pub const TIMES_ENV: &str = "CCID_TIMES";

/// A gate is a subprocess that may or may not have to wait: nothing shorter than this is a wait.
const GATE_QUIET: Duration = Duration::from_secs(1);

thread_local! {
    static LEDGER: RefCell<Ledger> = RefCell::default();
    static GATE: RefCell<Option<Pending>> = const { RefCell::new(None) };
    static TOLD: RefCell<Option<Told>> = const { RefCell::new(None) };
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

pub fn ledger() -> Ledger {
    LEDGER.with(|ledger| ledger.borrow().clone())
}

/// What was waited since `before` was taken.
pub fn since(before: &Ledger) -> Ledger {
    let mut now = ledger();
    for (cause, waited) in &mut now {
        *waited = waited.saturating_sub(before.get(cause).copied().unwrap_or_default());
    }
    now.retain(|_, waited| !waited.is_zero());
    now
}

pub fn total(ledger: &Ledger) -> Duration {
    ledger.values().sum()
}

pub fn add(cause: &str, waited: Duration) {
    LEDGER.with(|ledger| *ledger.borrow_mut().entry(cause.to_owned()).or_default() += waited);
}

/// A deadline after `waited`: the time does not count. A wait that ran past the deadline it began under gets
/// nothing back, so what bounded the waiting still bounds it; all credit together ends at `ceiling`.
pub fn credit(deadline: Instant, waited: Duration, ceiling: Instant) -> Instant {
    if Instant::now() >= deadline {
        return deadline;
    }
    deadline
        .checked_add(waited)
        .map_or(deadline, |later| later.min(ceiling.max(deadline)))
}

/// How far `deadline` can be credited: waiting may add as much again as there is time for the work.
pub fn ceiling(deadline: Instant) -> Instant {
    deadline
        .checked_add(deadline.saturating_duration_since(Instant::now()))
        .unwrap_or(deadline)
}

fn seconds(waited: Duration) -> f64 {
    (waited.as_secs_f64() * 10.0).round() / 10.0
}

/// One wait that is happening. Dropping it ends it.
pub struct Waiting {
    cause: &'static str,
    what: String,
    since: Instant,
}

/// Say that a wait begins: what for, and who holds it where that is known.
pub fn begin(cause: &'static str, what: impl Into<String>, holder: Option<&str>) -> Waiting {
    let mut what = what.into();
    match holder {
        Some(holder) => {
            eprintln!("ccid: waiting for {what} held by {holder}");
            // The line at the end says for whom the wait was, too.
            what = format!("{what}, held by {holder}");
        }
        None => eprintln!("ccid: waiting for {what}"),
    }
    stand(true);
    Waiting {
        cause,
        what,
        since: Instant::now(),
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        stand(false);
        let waited = self.since.elapsed();
        add(self.cause, waited);
        eprintln!("ccid: waited {} s for {}", seconds(waited), self.what);
    }
}

/// The name a process carries (`/proc/<pid>/comm`) while it waits, so that whoever watches it from outside does not
/// take its standing still for being stuck.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const WAITING_NAME: &str = "ccid-waiting";

static WAITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Count a wait that begins or ends, and show it in the process's name.
fn stand(begins: bool) {
    use std::sync::atomic::Ordering;
    let waits = if begins {
        WAITS.fetch_add(1, Ordering::SeqCst) + 1
    } else {
        WAITS.fetch_sub(1, Ordering::SeqCst).saturating_sub(1)
    };
    #[cfg(target_os = "linux")]
    if waits == usize::from(begins) {
        static OWN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let own = OWN.get_or_init(|| {
            std::fs::read_to_string("/proc/self/comm")
                .map(|name| name.trim_end().to_owned())
                .unwrap_or_default()
        });
        // Best effort: a process that cannot rename itself is watched as if it did not wait.
        let name = if begins { WAITING_NAME } else { own };
        let _ = std::fs::write("/proc/self/comm", name);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = waits;
}

/// Whether this process is in a wait of its own.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn waiting_here() -> bool {
    WAITS.load(std::sync::atomic::Ordering::SeqCst) > 0
}

struct Pending {
    cause: &'static str,
    what: String,
    mark: PathBuf,
    since: Instant,
    asked: SystemTime,
    told: bool,
}

impl Pending {
    fn end(self, waited: Duration) -> Option<Duration> {
        if !self.told && waited < GATE_QUIET {
            return None;
        }
        add(self.cause, waited);
        eprintln!("ccid: waited {} s for {}", seconds(waited), self.what);
        Some(waited)
    }
}

/// A wait inside a subprocess that leaves `mark` when it is over and the work begins. The command runner calls
/// [`poll`] while the subprocess runs.
pub struct Gate(());

pub fn gate(cause: &'static str, what: impl Into<String>, mark: &Path) -> Gate {
    GATE.with(|gate| {
        *gate.borrow_mut() = Some(Pending {
            cause,
            what: what.into(),
            mark: mark.to_owned(),
            since: Instant::now(),
            asked: SystemTime::now(),
            told: false,
        });
    });
    stand(true);
    Gate(())
}

/// The waits of other processes below the running command, followed through the file they tell them in.
struct Told {
    file: PathBuf,
    /// Up to where time is already counted: waits that overlap count once.
    until: u128,
}

/// Follows a file of waits until it is dropped.
pub struct Followed(());

pub fn follow(file: &Path) -> Followed {
    TOLD.with(|told| {
        *told.borrow_mut() = Some(Told {
            file: file.to_owned(),
            until: 0,
        });
    });
    Followed(())
}

impl Drop for Followed {
    fn drop(&mut self) {
        told_since_last();
        TOLD.with(|told| told.borrow_mut().take());
    }
}

fn millis(time: SystemTime) -> u128 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis())
}

/// How often a process that waits below a check looks whether anything of the check still works.
const LOOK: Duration = Duration::from_millis(500);

/// In a process below a check: `take` a lock that another holds, and tell the check (through `file`) the time in
/// which nothing of it worked. A sibling of this process that works while it waits keeps the check's clock running.
pub fn wait_below<T: Send>(
    file: &Path,
    take: impl FnOnce() -> std::io::Result<T> + Send,
) -> std::io::Result<T> {
    let mark = waiting_mark(file, std::process::id());
    let _ = std::fs::write(&mark, "");
    let (taken, ended) = std::sync::mpsc::channel();
    use std::sync::mpsc::RecvTimeoutError;
    let got = std::thread::scope(|scope| {
        scope.spawn(move || {
            let _ = taken.send(take());
        });
        // Since when the check has stood still, and the last moment it was seen to.
        let mut still: Option<(SystemTime, SystemTime)> = None;
        loop {
            let got = ended.recv_timeout(LOOK);
            let now = SystemTime::now();
            if stands_still(file) {
                // The first look opens a span; it is worth what later looks confirm, and the end of the wait.
                still = Some((still.map_or(now, |(from, _)| from), now));
            } else if let Some((from, seen)) = still.take() {
                tell_span(file, from, seen);
            }
            if !matches!(got, Err(RecvTimeoutError::Timeout)) {
                if let Some((from, seen)) = still {
                    tell_span(file, from, seen);
                }
                return got.unwrap_or_else(|gone| Err(std::io::Error::other(gone.to_string())));
            }
        }
    });
    let _ = std::fs::remove_file(&mark);
    got
}

fn waiting_mark(file: &Path, pid: u32) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(format!(".waiting-{pid}"));
    name.into()
}

/// Whether nothing of this process's command works: every process of its group, and every one started below it,
/// either waits itself or is asleep above one that does. Without `/proc` nothing can be told, so no.
fn stands_still(file: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    // pid -> (state, parent, process group)
    let processes: BTreeMap<u32, (char, u32, u32)> = entries
        .filter_map(|entry| {
            let pid: u32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
            let state = fields.next()?.chars().next()?;
            let parent = fields.next()?.parse().ok()?;
            let group = fields.next()?.parse().ok()?;
            Some((pid, (state, parent, group)))
        })
        .collect();
    let Some(&(_, _, group)) = processes.get(&std::process::id()) else {
        return false;
    };
    let waits = |pid: u32| pid == std::process::id() || waiting_mark(file, pid).exists();
    let table = &processes;
    let above = move |mut pid: u32| {
        std::iter::from_fn(move || {
            let parent = table.get(&pid)?.1;
            pid = parent;
            (parent > 1).then_some(parent)
        })
        .take(table.len())
    };
    let ours = |pid: u32| {
        std::iter::once(pid)
            .chain(above(pid))
            .any(|pid| processes.get(&pid).is_some_and(|found| found.2 == group))
    };
    let waiting: Vec<u32> = processes
        .keys()
        .copied()
        .filter(|&pid| waits(pid))
        .collect();
    let parents: std::collections::BTreeSet<u32> =
        waiting.iter().flat_map(|&pid| above(pid)).collect();
    processes.iter().all(|(&pid, &(state, ..))| {
        !ours(pid)
            || state == 'Z'
            || waiting.contains(&pid)
            || (state == 'S' && parents.contains(&pid))
    })
}

fn tell_span(file: &Path, from: SystemTime, to: SystemTime) {
    told_line(file, &format!("{} {}", millis(from), millis(to)));
}

fn told_line(file: &Path, line: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    {
        let _ = writeln!(file, "{line}");
    }
}

fn told_since_last() -> Option<Duration> {
    TOLD.with(|told| {
        let mut told = told.borrow_mut();
        let told = told.as_mut()?;
        let text = std::fs::read_to_string(&told.file).ok()?;
        let mut waits: Vec<(u128, u128)> = text
            .lines()
            .filter_map(|line| {
                let (from, to) = line.split_once(' ')?;
                Some((from.parse().ok()?, to.parse().ok()?))
            })
            .collect();
        waits.sort_unstable();
        let mut new = 0;
        for (from, to) in waits {
            new += to.saturating_sub(from.max(told.until));
            told.until = told.until.max(to);
        }
        let new = Duration::from_millis(u64::try_from(new).ok()?);
        (!new.is_zero()).then(|| {
            add("typescript-lock", new);
            new
        })
    })
}

/// The wait that just ended, once: behind a gate, or told by a process below. A lasting gate is announced here.
pub fn poll() -> Option<Duration> {
    match (gate_ended(), told_since_last()) {
        (Some(gate), Some(told)) => Some(gate + told),
        (gate, told) => gate.or(told),
    }
}

fn gate_ended() -> Option<Duration> {
    GATE.with(|gate| {
        let mut gate = gate.borrow_mut();
        let pending = gate.as_mut()?;
        if pending.mark.exists() {
            let pending = gate.take()?;
            // The command runs: from here on it can stand still like any other.
            stand(false);
            let waited = pending.since.elapsed();
            return pending.end(waited);
        }
        if !pending.told && pending.since.elapsed() >= GATE_QUIET {
            eprintln!("ccid: waiting for {}", pending.what);
            pending.told = true;
        }
        None
    })
}

impl Drop for Gate {
    fn drop(&mut self) {
        // Still pending: the wait did not end while the command was polled.
        if let Some(pending) = GATE.with(|gate| gate.borrow_mut().take()) {
            stand(false);
            // Nobody polled: the mark's time says when the wait ended, and without a mark it never did.
            let waited = std::fs::metadata(&pending.mark)
                .and_then(|meta| meta.modified())
                .ok()
                .map_or_else(
                    || pending.since.elapsed(),
                    |ended| ended.duration_since(pending.asked).unwrap_or_default(),
                );
            pending.end(waited);
        }
    }
}

/// CPU seconds of this process and of every child it has waited for (Linux; `/proc` counts in hundredths). Work a
/// daemon does for a command, a Nix build for one, is not among them.
pub fn cpu_seconds() -> Option<f64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The command name is parenthesised and may contain spaces; utime, stime, cutime, cstime are fields 14 to 17.
    let fields = stat.rsplit_once(')')?.1.split_whitespace().skip(11).take(4);
    let ticks: Vec<u64> = fields.filter_map(|field| field.parse().ok()).collect();
    (ticks.len() == 4).then(|| ticks.iter().sum::<u64>() as f64 / 100.0)
}

/// `work X s, waiting Y s (largest cause Z: by cause), CPU C s`.
pub fn line(elapsed: Duration, waits: &Ledger, cpu: Option<f64>) -> String {
    let waiting = total(waits);
    let mut line = format!(
        "total {} s: work {} s, waiting {} s",
        seconds(elapsed),
        seconds(elapsed.saturating_sub(waiting)),
        seconds(waiting)
    );
    if let Some((largest, _)) = waits.iter().max_by_key(|(_, waited)| **waited) {
        let causes: Vec<String> = waits
            .iter()
            .map(|(cause, waited)| format!("{cause} {} s", seconds(*waited)))
            .collect();
        line.push_str(&format!(
            " (largest cause {largest}; {})",
            causes.join(", ")
        ));
    }
    if let Some(cpu) = cpu {
        line.push_str(&format!(", CPU {} s", (cpu * 10.0).round() / 10.0));
    }
    line
}

/// Held over a run of checks. The outermost one reports the run when it ends: into the file of [`TIMES_ENV`] for
/// the job above, else as one line.
pub struct Report {
    since: Instant,
    before: Ledger,
    cpu: Option<f64>,
}

pub fn report() -> Report {
    DEPTH.with(|depth| depth.set(depth.get() + 1));
    Report {
        since: Instant::now(),
        before: ledger(),
        cpu: cpu_seconds(),
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        let depth = DEPTH.with(|depth| {
            depth.set(depth.get() - 1);
            depth.get()
        });
        // The task of a result cache is told to its caller through the check's receipt.
        if depth > 0 || std::env::var_os("CCID_CACHE_CHILD").is_some() {
            return;
        }
        let waits = since(&self.before);
        if let Some(file) = std::env::var_os(TIMES_ENV) {
            append(Path::new(&file), &waits);
        } else {
            let cpu = self.cpu.zip(cpu_seconds()).map(|(from, to)| to - from);
            eprintln!("ccid check: {}", line(self.since.elapsed(), &waits, cpu));
        }
    }
}

/// One line of the job's file; a file that cannot be written loses the line, never the run.
fn append(file: &Path, waits: &Ledger) {
    use std::io::Write;
    let line: BTreeMap<&str, f64> = waits
        .iter()
        .map(|(cause, waited)| (cause.as_str(), waited.as_secs_f64()))
        .collect();
    if let (Ok(line), Ok(mut file)) = (
        serde_json::to_string(&line),
        std::fs::OpenOptions::new().append(true).open(file),
    ) {
        let _ = writeln!(file, "{line}");
    }
}

/// Enter the waits another process reported.
pub fn add_seconds(waits: &BTreeMap<String, f64>) {
    for (cause, waited) in waits {
        if let Ok(waited) = Duration::try_from_secs_f64(*waited) {
            add(cause, waited);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_credited_to_the_deadline_only_if_it_ended_before_it_and_up_to_the_ceiling() {
        let now = Instant::now();
        let deadline = now + Duration::from_secs(100);
        let ceiling = now + Duration::from_secs(150);
        let wait = Duration::from_secs(30);
        assert_eq!(credit(deadline, wait, ceiling), deadline + wait);
        assert_eq!(credit(deadline, wait * 3, ceiling), ceiling);
        // Past its deadline: nothing comes back.
        assert_eq!(credit(now, wait, ceiling), now);
    }

    #[test]
    fn waits_add_up_by_cause_and_the_line_names_the_largest() {
        let before = ledger();
        add("heavy-eval", Duration::from_secs(30));
        add("toolchain-lock", Duration::from_secs(5));
        add("heavy-eval", Duration::from_secs(10));
        let waits = since(&before);
        assert_eq!(total(&waits), Duration::from_secs(45));
        assert_eq!(
            line(Duration::from_secs(60), &waits, Some(12.34)),
            "total 60 s: work 15 s, waiting 45 s (largest cause heavy-eval; heavy-eval 40 s, toolchain-lock 5 s), CPU 12.3 s"
        );
        assert_eq!(
            line(Duration::from_secs(2), &Ledger::new(), None),
            "total 2 s: work 2 s, waiting 0 s"
        );
    }

    #[test]
    fn a_gate_that_leaves_its_mark_at_once_is_no_wait_and_one_that_lasts_is() {
        let folder = tempfile::tempdir().unwrap();
        let mark = folder.path().join("started");
        let before = ledger();
        let quick = gate("admission", "admission", &mark);
        std::fs::write(&mark, "").unwrap();
        assert_eq!(poll(), None);
        drop(quick);
        assert!(since(&before).is_empty());

        std::fs::remove_file(&mark).unwrap();
        let slow = gate("admission", "admission", &mark);
        std::thread::sleep(GATE_QUIET);
        assert_eq!(poll(), None);
        std::fs::write(&mark, "").unwrap();
        assert!(poll().is_some_and(|waited| waited >= GATE_QUIET));
        drop(slow);
        assert!(total(&since(&before)) >= GATE_QUIET);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_cpu_of_this_process_and_its_children_can_be_read() {
        assert!(cpu_seconds().is_some_and(|cpu| cpu >= 0.0));
    }
}
