//! One line per step of a run's preparation, with its seconds, on stderr: `ccid step: <name>: <seconds> s`. Always these
//! words, so the logs of many jobs can be counted. Output only: nothing here is part of a result key.

use std::time::Instant;

pub(crate) struct Steps {
    since: Instant,
}

impl Steps {
    pub(crate) fn start() -> Self {
        Self {
            since: Instant::now(),
        }
    }

    /// The step `name` has ended: the time since the last one.
    pub(crate) fn done(&mut self, name: &str) {
        eprintln!("{}", line(name, self.since.elapsed().as_secs_f64()));
        self.since = Instant::now();
    }
}

fn line(name: &str, seconds: f64) -> String {
    format!("ccid step: {name}: {seconds:.1} s")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_step_line_reads_the_same_every_time_and_is_no_notice_of_a_skip() {
        for name in [
            "superseded check",
            "checkout",
            "plan",
            "batch verdict",
            "submodules and history",
            "fleet data",
            "siblings",
            "render check",
            "runtime",
            "dependency fetch",
            "tools",
            "result keys",
        ] {
            let line = super::line(name, 1.25);
            assert_eq!(line, format!("ccid step: {name}: 1.2 s"));
            assert!(!ccidl::notices::is_skip_notice(&line), "{line}");
        }
    }
}
