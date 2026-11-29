//! CLI entrypoint for `trellis-boot-guard`.
//!
//! Provides scriptable, JSON-emitting subcommands for bootloader detection, UAPI.1
//! filename transitions, GRUB one-shot fallback planning, and post-boot assessment.
//! Every filesystem path is injectable via CLI flags so the binary can be tested
//! end-to-end inside temporary directories without touching `/boot`.

use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde::Serialize;

use trellis_boot_guard::assess::{ObservedBootState, assess_boot};
use trellis_boot_guard::bootloader::{
    bless_entry_name, detect_bootloader_in_root, parse_boot_entry_name, plan_grub_one_shot,
    stage_candidate_name,
};
use trellis_boot_guard::checkpoint::load_checkpoint;
use trellis_boot_guard::forensics::{
    DEFAULT_MAX_ARTIFACTS, DEFAULT_MAX_BYTES_PER_ARTIFACT, DEFAULT_MAX_TOTAL_BYTES,
    collect_pstore_artifacts,
};

#[derive(Debug, Parser)]
#[command(
    name = "trellis-boot-guard",
    version,
    about = "Boot-level A/B fallback, UAPI.1 boot counting, and post-crash forensics for Trellis Desktop"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Detect the bootloader layout beneath a boot root (default: `/boot`).
    Detect {
        /// Boot partition root to inspect.
        #[arg(long, default_value = "/boot")]
        boot_root: PathBuf,
    },
    /// Parse and validate a UAPI.1 `systemd-boot` `.conf` filename.
    ParseEntry {
        /// Boot entry filename (basename only, e.g. `trellis+2-0.conf`).
        name: String,
    },
    /// Compute the UAPI.1 candidate filename for staging with `tries` attempts.
    StageName {
        /// Base `.conf` entry filename.
        base_name: String,
        /// Allowed boot attempts before fallback (>= 1).
        #[arg(long, default_value_t = 2)]
        tries: u32,
    },
    /// Strip UAPI.1 boot-counting suffixes to compute the blessed filename.
    BlessName {
        /// Current `.conf` entry filename.
        entry_name: String,
    },
    /// Produce a shell-free GRUB one-shot fallback plan (`grub-set-default` + `grub-reboot`).
    PlanGrub {
        /// Last-Known-Good GRUB menu entry title/ID.
        #[arg(long)]
        lkg: String,
        /// Candidate GRUB menu entry title/ID to test once.
        #[arg(long)]
        candidate: String,
    },
    /// Assess a reboot checkpoint against observed boot state and optional `pstore` dirs.
    Assess {
        /// Path to `pending_reboot.json`.
        #[arg(long)]
        checkpoint: PathBuf,
        /// Boot root used for bootloader detection.
        #[arg(long, default_value = "/boot")]
        boot_root: PathBuf,
        /// Currently running boot entry filename or GRUB title.
        #[arg(long)]
        current_entry: String,
        /// Observed kernel release (`uname -r`).
        #[arg(long)]
        kernel_release: Option<String>,
        /// Whether `trellis-comp` reported healthy startup.
        #[arg(long, default_value_t = false)]
        compositor_healthy: bool,
        /// Active systemd unit names (may be passed repeatedly).
        #[arg(long = "active-unit")]
        active_units: Vec<String>,
        /// `pstore` directories to scan on fallback (may be passed repeatedly).
        #[arg(long = "pstore-dir")]
        pstore_dirs: Vec<PathBuf>,
    },
}

#[derive(Serialize)]
struct StringOutput {
    value: String,
}

fn emit_json<T: Serialize>(value: &T) -> io::Result<()> {
    let json = serde_json::to_string_pretty(value)
        .map_err(|err| io::Error::other(format!("JSON serialization failed: {err}")))?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{json}")
}

fn emit_error(msg: &str) {
    let mut stderr = io::stderr().lock();
    let _ = writeln!(stderr, "trellis-boot-guard error: {msg}");
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Detect { boot_root } => {
            let kind = detect_bootloader_in_root(&boot_root);
            emit_json(&kind).map_err(|err| err.to_string())
        }
        Command::ParseEntry { name } => {
            let parsed = parse_boot_entry_name(&name).map_err(|err| err.to_string())?;
            emit_json(&parsed).map_err(|err| err.to_string())
        }
        Command::StageName { base_name, tries } => {
            let value = stage_candidate_name(&base_name, tries).map_err(|err| err.to_string())?;
            emit_json(&StringOutput { value }).map_err(|err| err.to_string())
        }
        Command::BlessName { entry_name } => {
            let value = bless_entry_name(&entry_name).map_err(|err| err.to_string())?;
            emit_json(&StringOutput { value }).map_err(|err| err.to_string())
        }
        Command::PlanGrub { lkg, candidate } => {
            let plan = plan_grub_one_shot(&lkg, &candidate).map_err(|err| err.to_string())?;
            emit_json(&plan).map_err(|err| err.to_string())
        }
        Command::Assess {
            checkpoint,
            boot_root,
            current_entry,
            kernel_release,
            compositor_healthy,
            active_units,
            pstore_dirs,
        } => {
            let cp = load_checkpoint(&checkpoint).map_err(|err| err.to_string())?;
            let dir_refs: Vec<&std::path::Path> =
                pstore_dirs.iter().map(PathBuf::as_path).collect();
            let forensics = collect_pstore_artifacts(
                &dir_refs,
                DEFAULT_MAX_BYTES_PER_ARTIFACT,
                DEFAULT_MAX_TOTAL_BYTES,
                DEFAULT_MAX_ARTIFACTS,
            )
            .map_err(|err| err.to_string())?;
            let observed = ObservedBootState {
                bootloader: detect_bootloader_in_root(&boot_root),
                current_boot_entry: current_entry,
                current_kernel_release: kernel_release,
                compositor_healthy,
                active_units,
            };
            let assessment = assess_boot(cp.as_ref(), &observed, forensics);
            emit_json(&assessment).map_err(|err| err.to_string())
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            emit_error(&msg);
            ExitCode::FAILURE
        }
    }
}
