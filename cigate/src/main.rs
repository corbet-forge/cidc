//! `cigate`: the publication gate as a binary — `wait`, `wait-all`,
//! `extra`, `render-state`, `render-skips-ci`, `host-gate` and
//! `newer-green`, each a subcommand of the matching `fleet_ci_gate*`
//! function of `ci-gate.sh`. Every stdout/stderr line and exit code
//! matches the shell library; see the library docs for the contract.

use cigate::{
    Engine, Env, HostOutcome, Sink, StdSink, gate, gate_all, gate_extra, host_gate_setup,
    newer_green, read_token, render_skips_ci, render_state_value,
};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

/// The publication gate: nothing unchecked is ever published.
#[derive(Debug, Parser)]
#[command(name = "cigate", version, about, long_about = None)]
struct Cli {
    /// Repository API base (default: FLEET_CI_GATE_API).
    #[arg(long, value_name = "URL", env = "FLEET_CI_GATE_API")]
    api: Option<String>,

    /// Token file (default: FORGEJO_TOKEN_FILE, else
    /// ${CI_CREDENTIALS_DIR:-$PWD/.ci-credentials}/forgejo-token).
    #[arg(long, value_name = "PATH")]
    token_file: Option<PathBuf>,

    #[command(subcommand)]
    command: Command_,
}

#[derive(Debug, Subcommand)]
enum Command_ {
    /// Wait for the gate context of a commit (fleet_ci_gate).
    Wait {
        /// The full 40-hex commit id to wait for.
        sha: String,
    },
    /// Wait for every required workflow of a commit (fleet_ci_gate_all).
    WaitAll {
        /// The full 40-hex commit id to wait for.
        sha: String,
    },
    /// Wait for each further context of FLEET_CI_GATE_ALSO (fleet_ci_gate_extra).
    Extra {
        /// The full 40-hex commit id to wait for.
        sha: String,
    },
    /// Print the render workflow's verdict for a commit (fleet_ci_gate_render_state).
    RenderState {
        /// The full 40-hex commit id to read.
        sha: String,
    },
    /// Exit 0 when the render commit of a commit may carry [CI SKIP] (fleet_render_commit_skips_ci).
    RenderSkipsCi {
        /// The full 40-hex commit id to read.
        sha: String,
    },
    /// Per-host release narrowing for a flake (fleet_ci_host_gate_setup).
    HostGate {
        /// The flake reference (its lib.hostChecks are evaluated).
        flake_ref: String,

        /// Also print the narrowed hosts to --export-hosts-file PATH.
        #[arg(long, value_name = "PATH")]
        export_hosts_file: Option<PathBuf>,
    },
    /// Print the newest green commit of main newer than a commit (fleet_ci_newer_green).
    NewerGreen {
        /// The full 40-hex commit id to coalesce from.
        sha: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    ExitCode::from(run(&cli) as u8)
}

fn run(cli: &Cli) -> i32 {
    let env = Env::from_env();
    let mut sink = StdSink;
    if let Command_::HostGate {
        flake_ref,
        export_hosts_file,
    } = &cli.command
    {
        let outcome = host_gate_setup(&env, flake_ref, &mut sink);
        return match outcome {
            HostOutcome::Unchanged => 0,
            HostOutcome::Blocked { .. } => 1,
            HostOutcome::Narrowed(hosts) => {
                if let Some(path) = export_hosts_file {
                    match std::fs::write(path, format!("{hosts}\n")) {
                        Ok(()) => 0,
                        Err(e) => {
                            sink.err(&format!("cigate: cannot write {}: {e}", path.display()));
                            1
                        }
                    }
                } else {
                    sink.out(&format!("NIXDEPLOY_HOSTS={hosts}"));
                    0
                }
            }
        };
    }

    let api = cli
        .api
        .clone()
        .or_else(|| std::env::var("FLEET_CI_GATE_API").ok())
        .unwrap_or_default();
    let token = read_token(
        cli.token_file.as_deref(),
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    );
    let client = cidf::http::Client::with(cidf::http::Settings {
        user_agent: concat!("cigate/", env!("CARGO_PKG_VERSION")).to_owned(),
        timeout: Duration::from_secs(20),
        connect_timeout: Some(Duration::from_secs(10)),
        ..cidf::http::Settings::default()
    });
    let engine = Engine::new(Arc::new(client), api, token);

    match &cli.command {
        Command_::Wait { sha } => gate(&engine, &env, sha, &mut sink),
        Command_::WaitAll { sha } => gate_all(&engine, &env, sha, &mut sink),
        Command_::Extra { sha } => gate_extra(&engine, &env, sha, &mut sink),
        Command_::RenderState { sha } => match render_state_value(&engine, &env, sha, &mut sink) {
            Ok(value) => {
                sink.out(&value);
                0
            }
            Err(code) => code,
        },
        Command_::RenderSkipsCi { sha } => render_skips_ci(&engine, &env, sha, &mut sink),
        Command_::HostGate { .. } => unreachable!("handled above"),
        Command_::NewerGreen { sha } => newer_green(&engine, &env, sha, &mut sink),
    }
}
