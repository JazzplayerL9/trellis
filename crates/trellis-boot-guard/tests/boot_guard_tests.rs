//! Adversarial unit & isolated `/tmp` integration tests for `trellis-boot-guard`.
//!
//! Zero tests touch `/boot`, `/sys/fs/pstore`, or `~/.local` — every test operates on
//! a unique throwaway directory under `std::env::temp_dir()`.

use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use trellis_boot_guard::assess::{
    BootAssessment, BootGuardBackend as _, FsSystemdBootBackend, ObservedBootState, assess_boot,
};
use trellis_boot_guard::bootloader::{
    BootEntryName, BootloaderKind, bless_entry_name, detect_bootloader_in_root, normalize_entry_id,
    parse_boot_entry_name, plan_grub_one_shot, record_boot_attempt, stage_candidate_name,
};
use trellis_boot_guard::checkpoint::{
    BootAssertion, CURRENT_CHECKPOINT_SCHEMA_VERSION, MAX_CHECKPOINT_BYTES, RebootCheckpoint,
    clear_checkpoint, load_checkpoint, load_checkpoint_with_limit, save_checkpoint,
    save_checkpoint_with_limit,
};
use trellis_boot_guard::error::BootGuardError;
use trellis_boot_guard::forensics::{
    DEFAULT_MAX_BYTES_PER_ARTIFACT, DEFAULT_MAX_TOTAL_BYTES, ForensicReport,
    collect_pstore_artifacts,
};

type TestResult = Result<(), Box<dyn Error>>;

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, std::io::Error> {
        let id = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("trellis-boot-guard-{prefix}-{pid}-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn detects_systemd_boot_grub_grub2_and_unknown_in_isolated_roots() -> TestResult {
    let sd = TempDir::new("detect-sd")?;
    fs::create_dir_all(sd.path.join("loader/entries"))?;
    assert_eq!(
        detect_bootloader_in_root(&sd.path),
        BootloaderKind::SystemdBoot
    );

    let grub = TempDir::new("detect-grub")?;
    fs::create_dir_all(grub.path.join("grub"))?;
    fs::write(grub.path.join("grub/grub.cfg"), "# grub")?;
    assert_eq!(detect_bootloader_in_root(&grub.path), BootloaderKind::Grub);

    let grub2 = TempDir::new("detect-grub2")?;
    fs::create_dir_all(grub2.path.join("grub2"))?;
    fs::write(grub2.path.join("grub2/grub.cfg"), "# grub2")?;
    assert_eq!(detect_bootloader_in_root(&grub2.path), BootloaderKind::Grub);

    let empty = TempDir::new("detect-empty")?;
    assert_eq!(
        detect_bootloader_in_root(&empty.path),
        BootloaderKind::Unknown
    );
    Ok(())
}

#[test]
fn uapi_boot_counting_full_lifecycle_and_exhaustion() -> TestResult {
    let base = "arch-6.12.1-trellis.conf";
    let parsed_base = parse_boot_entry_name(base)?;
    assert_eq!(
        parsed_base,
        BootEntryName {
            stem: "arch-6.12.1-trellis".to_owned(),
            tries_left: None,
            tries_done: None,
        }
    );
    assert!(!parsed_base.is_counted());
    assert!(!parsed_base.is_exhausted());
    assert_eq!(parsed_base.format_filename(), base);

    // Stage with 2 tries.
    let staged = stage_candidate_name(base, 2)?;
    assert_eq!(staged, "arch-6.12.1-trellis+2.conf");
    let parsed_staged = parse_boot_entry_name(&staged)?;
    assert!(parsed_staged.is_counted());
    assert!(!parsed_staged.is_exhausted());
    assert_eq!(parsed_staged.tries_left, Some(2));
    assert_eq!(parsed_staged.tries_done, None);
    assert_eq!(parsed_staged.format_filename(), staged);

    // First boot attempt: +2 -> +1-1
    let attempt1 = record_boot_attempt(&staged)?;
    assert_eq!(attempt1, "arch-6.12.1-trellis+1-1.conf");
    let parsed_a1 = parse_boot_entry_name(&attempt1)?;
    assert!(parsed_a1.is_counted());
    assert!(!parsed_a1.is_exhausted());
    assert_eq!(parsed_a1.format_filename(), attempt1);

    // Blessing from +1-1 strips counters cleanly.
    let blessed = bless_entry_name(&attempt1)?;
    assert_eq!(blessed, base);

    // Second boot attempt: +1-1 -> +0-2 (exhausted!)
    let attempt2 = record_boot_attempt(&attempt1)?;
    assert_eq!(attempt2, "arch-6.12.1-trellis+0-2.conf");
    let parsed_a2 = parse_boot_entry_name(&attempt2)?;
    assert!(parsed_a2.is_counted());
    assert!(parsed_a2.is_exhausted());

    // Third attempt on exhausted entry MUST fail.
    assert!(matches!(
        record_boot_attempt(&attempt2),
        Err(BootGuardError::CannotDecrementEntry { .. })
    ));
    // Uncounted entry cannot be decremented.
    assert!(matches!(
        record_boot_attempt(base),
        Err(BootGuardError::CannotDecrementEntry { .. })
    ));
    // Re-staging replaces existing counter suffix cleanly.
    let restaged = stage_candidate_name(&attempt2, 3)?;
    assert_eq!(restaged, "arch-6.12.1-trellis+3.conf");
    // Staging with 0 tries is rejected.
    assert!(matches!(
        stage_candidate_name(base, 0),
        Err(BootGuardError::ZeroTriesRequested)
    ));
    Ok(())
}

#[test]
fn uapi_parser_rejects_malformed_and_traversal_inputs() {
    let invalid_cases = [
        "",
        ".conf",
        "+2.conf",
        "no-extension",
        "../escape.conf",
        "sub/entry.conf",
        "sub\\entry.conf",
        "foo..bar.conf",
        "bad\0null.conf",
        "bad\nline.conf",
        "entry+.conf",
        "entry+abc.conf",
        "entry+1-.conf",
        "entry+-1.conf",
        "entry+1-abc.conf",
        "entry+999999999999999999999.conf",
    ];
    for case in invalid_cases {
        assert!(
            matches!(
                parse_boot_entry_name(case),
                Err(BootGuardError::InvalidEntryName { .. })
            ),
            "expected InvalidEntryName for '{case}'"
        );
    }

    // Empty numeric sub-fields must specifically report ASCII-digit validation failure.
    let err = parse_boot_entry_name("entry+1-.conf")
        .err()
        .map_or_else(String::new, |e| e.to_string());
    assert!(err.contains("ASCII digits"), "unexpected error: {err}");
}

#[test]
fn normalize_entry_id_unifies_counted_systemd_entries_and_preserves_grub_titles() {
    assert_eq!(
        normalize_entry_id("trellis-cand+2.conf"),
        "trellis-cand.conf"
    );
    assert_eq!(
        normalize_entry_id("trellis-cand+1-1.conf"),
        "trellis-cand.conf"
    );
    assert_eq!(normalize_entry_id("trellis-cand.conf"), "trellis-cand.conf");
    assert_eq!(
        normalize_entry_id("  Arch Linux (6.12-trellis)  "),
        "Arch Linux (6.12-trellis)"
    );
}

#[test]
fn grub_one_shot_plan_validates_entries_and_generates_shell_free_argv() -> TestResult {
    let plan = plan_grub_one_shot("Arch Linux (LKG)", "Arch Linux (6.13 Candidate)")?;
    assert_eq!(plan.lkg_entry, "Arch Linux (LKG)");
    assert_eq!(plan.candidate_entry, "Arch Linux (6.13 Candidate)");
    assert_eq!(
        plan.pre_reboot_commands,
        vec![
            vec!["grub-set-default".to_owned(), "Arch Linux (LKG)".to_owned()],
            vec![
                "grub-reboot".to_owned(),
                "Arch Linux (6.13 Candidate)".to_owned()
            ],
        ]
    );
    assert_eq!(
        plan.bless_command,
        vec![
            "grub-set-default".to_owned(),
            "Arch Linux (6.13 Candidate)".to_owned()
        ]
    );

    // Reject blank, control chars, and colliding entries.
    assert!(matches!(
        plan_grub_one_shot("   ", "cand"),
        Err(BootGuardError::InvalidGrubPlan(_))
    ));
    assert!(matches!(
        plan_grub_one_shot("lkg", ""),
        Err(BootGuardError::InvalidGrubPlan(_))
    ));
    assert!(matches!(
        plan_grub_one_shot("lkg\nrm -rf /", "cand"),
        Err(BootGuardError::InvalidGrubPlan(_))
    ));
    assert!(matches!(
        plan_grub_one_shot("same", "  same  "),
        Err(BootGuardError::InvalidGrubPlan(_))
    ));
    // Entries that grub-reboot / grub-set-default would parse as options are rejected.
    for (lkg, cand) in [
        ("--help", "cand"),
        ("lkg", "-V"),
        ("lkg", "  --boot-directory=/tmp/evil"),
    ] {
        assert!(
            matches!(
                plan_grub_one_shot(lkg, cand),
                Err(BootGuardError::InvalidGrubPlan(ref msg)) if msg.contains("cannot start with '-'")
            ),
            "{lkg:?} / {cand:?} must be rejected"
        );
    }
    // A dash inside the title is fine.
    let dashed = plan_grub_one_shot("Arch Linux - LKG", "Arch-Linux-6.13")?;
    assert_eq!(
        dashed.bless_command,
        vec!["grub-set-default", "Arch-Linux-6.13"]
    );
    Ok(())
}

#[test]
fn checkpoint_atomic_save_load_clear_and_adversarial_validation() -> TestResult {
    let dir = TempDir::new("checkpoint")?;
    let cp_path = dir.path.join("state/pending_reboot.json");

    // Missing file returns Ok(None) and clear returns Ok(false).
    assert_eq!(load_checkpoint(&cp_path)?, None);
    assert!(!clear_checkpoint(&cp_path)?);

    let mut cp = RebootCheckpoint::new(
        "tx-42",
        "Upgrade Linux kernel to 6.13",
        "Verify compositor + Wi-Fi then bless boot entry",
        "trellis-6.13+2.conf",
        "trellis-lkg.conf",
    );
    cp.conversation_id = Some("conv-99".to_owned());
    cp.assertions.push(BootAssertion::ExpectedKernelRelease(
        "6.13.0-arch1".to_owned(),
    ));
    cp.assertions.push(BootAssertion::RequireSystemdUnitActive(
        "NetworkManager.service".to_owned(),
    ));

    save_checkpoint(&cp_path, &cp)?;
    let loaded = load_checkpoint(&cp_path)?.ok_or("expected saved checkpoint")?;
    assert_eq!(loaded, cp);

    // Exact byte-limit boundary checks on both writer and reader, plus safety constant check.
    assert_eq!(MAX_CHECKPOINT_BYTES, 262_144);
    let exact_len = fs::read(&cp_path)?.len();
    save_checkpoint_with_limit(&cp_path, &cp, exact_len)?;
    assert!(matches!(
        save_checkpoint_with_limit(&cp_path, &cp, exact_len.saturating_sub(1)),
        Err(BootGuardError::CheckpointTooLarge { .. })
    ));
    assert!(load_checkpoint_with_limit(&cp_path, exact_len)?.is_some());
    assert!(matches!(
        load_checkpoint_with_limit(&cp_path, exact_len.saturating_sub(1)),
        Err(BootGuardError::CheckpointTooLarge { .. })
    ));
    // Non-NotFound I/O errors (e.g. ENOTDIR when parent is a regular file, or clearing a directory)
    // must propagate as BootGuardError::Io rather than being swallowed.
    let invalid_child = cp_path.join("impossible.json");
    assert!(matches!(
        load_checkpoint(&invalid_child),
        Err(BootGuardError::Io { .. })
    ));
    assert!(matches!(
        clear_checkpoint(&dir.path),
        Err(BootGuardError::Io { .. })
    ));

    // Clear removes file cleanly.
    assert!(clear_checkpoint(&cp_path)?);
    assert_eq!(load_checkpoint(&cp_path)?, None);

    // Validation catches bad schema version, colliding LKG/expected, and blank assertions.
    let mut bad_ver = cp.clone();
    bad_ver.schema_version = CURRENT_CHECKPOINT_SCHEMA_VERSION + 1;
    assert!(matches!(
        bad_ver.validate(),
        Err(BootGuardError::InvalidCheckpoint(_))
    ));

    let mut colliding = cp.clone();
    colliding.expected_boot_entry = "trellis-lkg+2.conf".to_owned();
    assert!(matches!(
        colliding.validate(),
        Err(BootGuardError::InvalidCheckpoint(_))
    ));

    let mut blank_unit = cp.clone();
    blank_unit
        .assertions
        .push(BootAssertion::RequireSystemdUnitActive("   ".to_owned()));
    assert!(matches!(
        blank_unit.validate(),
        Err(BootGuardError::InvalidCheckpoint(_))
    ));

    let mut blank_kernel = cp;
    blank_kernel
        .assertions
        .push(BootAssertion::ExpectedKernelRelease(String::new()));
    assert!(matches!(
        blank_kernel.validate(),
        Err(BootGuardError::InvalidCheckpoint(_))
    ));

    Ok(())
}

#[test]
fn pstore_forensics_collects_shallow_dirs_enforces_budgets_and_skips_symlinks() -> TestResult {
    let root = TempDir::new("pstore")?;
    let sys_pstore = root.path.join("sys_pstore");
    let var_pstore = root.path.join("var_pstore");
    let missing_pstore = root.path.join("does_not_exist");
    fs::create_dir_all(&sys_pstore)?;
    fs::create_dir_all(var_pstore.join("2026-11-29"))?;
    fs::create_dir_all(var_pstore.join("2026-11-29/too-deep"))?;

    fs::write(
        sys_pstore.join("dmesg-ramoops-0"),
        "Kernel panic - not syncing: VFS: Unable to mount root fs",
    )?;
    fs::write(
        var_pstore.join("2026-11-29/console-ramoops-0"),
        "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    )?;
    // Deeper than 1 level should NOT be scanned.
    fs::write(
        var_pstore.join("2026-11-29/too-deep/ignored.log"),
        "should not be read",
    )?;

    // Symlink inside pstore MUST be ignored.
    let secret = root.path.join("outside_secret.txt");
    fs::write(&secret, "TOP_SECRET")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&secret, sys_pstore.join("symlink-leak"))?;

    let report = collect_pstore_artifacts(
        &[
            sys_pstore.as_path(),
            var_pstore.as_path(),
            missing_pstore.as_path(),
        ],
        16, // per-file cap
        24, // total cap across files
        8,
    );

    assert!(report.has_artifacts());
    assert_eq!(report.scanned_dirs.len(), 2);
    assert_eq!(report.artifacts.len(), 2);
    assert_eq!(report.skipped_files, 0);

    // First artifact sorted by path (`sys_pstore/dmesg-ramoops-0`): capped to 16 bytes.
    let a0 = report.artifacts.first().ok_or("missing a0")?;
    assert_eq!(a0.filename, "dmesg-ramoops-0");
    assert!(a0.truncated);
    assert_eq!(a0.excerpt.len(), 16);
    assert_eq!(a0.excerpt, "Kernel panic - n");

    // Second artifact (`var_pstore/2026-11-29/console-ramoops-0`): capped to remaining 8 bytes (24 - 16).
    let a1 = report.artifacts.get(1).ok_or("missing a1")?;
    assert_eq!(a1.filename, "console-ramoops-0");
    assert!(a1.truncated);
    assert_eq!(a1.excerpt.len(), 8);
    assert_eq!(a1.excerpt, "01234567");

    // Artifact count cap causes remaining files to be counted as skipped.
    let capped =
        collect_pstore_artifacts(&[sys_pstore.as_path(), var_pstore.as_path()], 64, 1024, 1);
    assert_eq!(capped.artifacts.len(), 1);
    assert_eq!(capped.skipped_files, 1);
    assert!(!ForensicReport::default().has_artifacts());

    // Exact-fit artifact MUST report truncated == false, and public default caps stay exact.
    assert_eq!(DEFAULT_MAX_BYTES_PER_ARTIFACT, 65_536);
    assert_eq!(DEFAULT_MAX_TOTAL_BYTES, 262_144);
    let exact_dir = root.path.join("exact_pstore");
    fs::create_dir_all(&exact_dir)?;
    fs::write(exact_dir.join("dmesg-0"), "12345")?;
    let exact_report = collect_pstore_artifacts(&[exact_dir.as_path()], 5, 5, 4);
    let exact_art = exact_report.artifacts.first().ok_or("missing exact_art")?;
    assert!(!exact_art.truncated);
    assert_eq!(exact_art.excerpt, "12345");

    // Non-NotFound I/O error (path beneath a regular file -> ENOTDIR) is recorded per path
    // and does NOT discard evidence from the other directories.
    let bad_dir = secret.join("not_a_dir");
    let mixed = collect_pstore_artifacts(&[bad_dir.as_path(), exact_dir.as_path()], 64, 64, 4);
    assert_eq!(mixed.errors.len(), 1);
    assert_eq!(mixed.errors.first().map(|e| e.path.clone()), Some(bad_dir));
    assert_eq!(mixed.scanned_dirs, vec![exact_dir]);
    assert_eq!(
        mixed.artifacts.first().map(|a| a.excerpt.as_str()),
        Some("12345")
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn unreadable_pstore_entry_is_recorded_and_collection_continues() -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;

    let root = TempDir::new("pstore-eacces")?;
    let dir = root.path.join("pstore");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("a-readable"), "panic A")?;
    let locked = dir.join("b-locked");
    fs::write(&locked, "secret")?;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000))?;
    fs::write(dir.join("c-readable"), "panic C")?;

    // Root (CAP_DAC_OVERRIDE) can read mode-000 files; only assert EACCES handling when the
    // kernel actually denies us.
    let denied = fs::File::open(&locked).is_err();
    let report = collect_pstore_artifacts(&[dir.as_path()], 64, 1024, 8);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o600))?;

    let excerpts: Vec<&str> = report
        .artifacts
        .iter()
        .map(|a| a.excerpt.as_str())
        .collect();
    if denied {
        assert_eq!(excerpts, vec!["panic A", "panic C"]);
        assert_eq!(report.errors.len(), 1);
        let err = report.errors.first().ok_or("missing error")?;
        assert_eq!(err.path, locked);
        assert!(err.error.contains("ermission denied"), "{}", err.error);
    } else {
        assert_eq!(excerpts, vec!["panic A", "secret", "panic C"]);
        assert_eq!(report.errors, Vec::new());
    }
    Ok(())
}

#[test]
fn assess_boot_handles_normal_ready_failed_assertions_and_lkg_fallback() -> TestResult {
    let mut cp = RebootCheckpoint::new(
        "tx-100",
        "Test kernel 6.13",
        "Bless kernel if healthy",
        "trellis-6.13+2.conf",
        "trellis-lkg.conf",
    );
    cp.assertions = vec![
        BootAssertion::RequireCompositorHealthy,
        BootAssertion::ExpectedKernelRelease("6.13.0-arch1".to_owned()),
        BootAssertion::RequireSystemdUnitActive("trellis-supervisor.service".to_owned()),
    ];

    let healthy_observed = ObservedBootState {
        bootloader: BootloaderKind::SystemdBoot,
        // Notice: systemd-boot decremented +2 -> +1-1; normalization must still match!
        current_boot_entry: "trellis-6.13+1-1.conf".to_owned(),
        current_kernel_release: Some("6.13.0-arch1".to_owned()),
        compositor_healthy: true,
        active_units: vec!["trellis-supervisor.service".to_owned()],
    };

    // 1. No checkpoint -> NormalBoot.
    assert_eq!(
        assess_boot(None, &healthy_observed, ForensicReport::default()),
        BootAssessment::NormalBoot
    );

    // 2. Candidate matched & all assertions passed -> CandidateReadyToBless.
    assert_eq!(
        assess_boot(Some(&cp), &healthy_observed, ForensicReport::default()),
        BootAssessment::CandidateReadyToBless {
            tx_id: "tx-100".to_owned(),
            entry: "trellis-6.13+1-1.conf".to_owned(),
        }
    );

    // 3. Candidate booted, but compositor unhealthy + wrong kernel + missing unit -> CandidateAssertionsFailed.
    let unhealthy_observed = ObservedBootState {
        bootloader: BootloaderKind::SystemdBoot,
        current_boot_entry: "trellis-6.13+1-1.conf".to_owned(),
        current_kernel_release: Some("6.12.9-arch1".to_owned()),
        compositor_healthy: false,
        active_units: Vec::new(),
    };
    let failed = assess_boot(Some(&cp), &unhealthy_observed, ForensicReport::default());
    let BootAssessment::CandidateAssertionsFailed {
        tx_id,
        entry,
        failures,
    } = failed
    else {
        return Err("expected CandidateAssertionsFailed".into());
    };
    assert_eq!(tx_id, "tx-100");
    assert_eq!(entry, "trellis-6.13+1-1.conf");
    assert_eq!(failures.len(), 3);

    // Missing kernel release also fails ExpectedKernelRelease.
    let no_kernel_observed = ObservedBootState {
        current_kernel_release: None,
        ..healthy_observed
    };
    assert!(matches!(
        assess_boot(Some(&cp), &no_kernel_observed, ForensicReport::default()),
        BootAssessment::CandidateAssertionsFailed { ref failures, .. } if failures.len() == 1
    ));

    // 4. Fell back to LKG entry -> FellBackToLkg carrying forensics!
    let lkg_observed = ObservedBootState {
        bootloader: BootloaderKind::SystemdBoot,
        current_boot_entry: "trellis-lkg.conf".to_owned(),
        current_kernel_release: Some("6.12.8-arch1".to_owned()),
        compositor_healthy: true,
        active_units: vec!["trellis-supervisor.service".to_owned()],
    };
    let fallback = assess_boot(Some(&cp), &lkg_observed, ForensicReport::default());
    assert!(matches!(
        fallback,
        BootAssessment::FellBackToLkg {
            ref tx_id,
            ref expected_entry,
            ref actual_entry,
            ..
        } if tx_id == "tx-100"
            && expected_entry == "trellis-6.13+2.conf"
            && actual_entry == "trellis-lkg.conf"
    ));
    Ok(())
}

#[test]
fn fs_systemd_boot_backend_stages_lists_protects_lkg_and_blesses() -> TestResult {
    let esp = TempDir::new("esp")?;
    let entries_dir = esp.path.join("loader/entries");
    fs::create_dir_all(&entries_dir)?;
    fs::write(entries_dir.join("trellis-lkg.conf"), "title Trellis LKG\n")?;

    let backend = FsSystemdBootBackend::new(entries_dir.clone());
    assert_eq!(backend.bootloader_kind(), BootloaderKind::SystemdBoot);
    assert_eq!(backend.entries_dir(), entries_dir.as_path());

    // Refuses to stage a candidate whose stem collides with existing LKG entry.
    assert!(matches!(
        backend.stage_candidate("trellis-lkg.conf", "title Bad\n", 2),
        Err(BootGuardError::EntryAlreadyExists { .. })
    ));

    // Stages candidate safely.
    let staged = backend.stage_candidate("trellis-6.13.conf", "title Trellis 6.13\n", 2)?;
    assert_eq!(staged, "trellis-6.13+2.conf");
    assert_eq!(
        backend.list_entries()?,
        vec!["trellis-6.13+2.conf", "trellis-lkg.conf"]
    );

    // Refuses to stage duplicate candidate filename.
    assert!(matches!(
        backend.stage_candidate("trellis-6.13.conf", "title Dup\n", 2),
        Err(BootGuardError::EntryAlreadyExists { .. })
    ));

    // Simulate systemd-boot renaming +2 -> +1-1 on first boot, then bless.
    let attempted = record_boot_attempt(&staged)?;
    fs::rename(entries_dir.join(&staged), entries_dir.join(&attempted))?;

    let blessed = backend.bless_entry(&attempted)?;
    assert_eq!(blessed, "trellis-6.13.conf");
    assert_eq!(
        backend.list_entries()?,
        vec!["trellis-6.13.conf", "trellis-lkg.conf"]
    );

    // Blessing an already-blessed entry is idempotent; blessing a missing entry fails.
    assert_eq!(
        backend.bless_entry("trellis-6.13.conf")?,
        "trellis-6.13.conf"
    );
    assert!(matches!(
        backend.bless_entry("missing+1.conf"),
        Err(BootGuardError::EntryNotFound { .. })
    ));
    Ok(())
}

#[test]
fn cli_assess_subcommand_reports_fallback_with_pstore_forensics_as_json() -> TestResult {
    let root = TempDir::new("cli")?;
    let boot_root = root.path.join("boot");
    fs::create_dir_all(boot_root.join("loader/entries"))?;
    let pstore_dir = root.path.join("pstore");
    fs::create_dir_all(&pstore_dir)?;
    fs::write(
        pstore_dir.join("dmesg-ramoops-0"),
        "BUG: unable to handle kernel paging",
    )?;

    let cp_path = root.path.join("pending_reboot.json");
    let cp = RebootCheckpoint::new(
        "tx-cli-1",
        "Test candidate kernel",
        "Inspect crash if fallback",
        "trellis-cand+2.conf",
        "trellis-lkg.conf",
    );
    save_checkpoint(&cp_path, &cp)?;

    let output = Command::new(env!("CARGO_BIN_EXE_trellis-boot-guard"))
        .args(["assess", "--checkpoint"])
        .arg(&cp_path)
        .arg("--boot-root")
        .arg(&boot_root)
        .args([
            "--current-entry",
            "trellis-lkg.conf",
            "--compositor-healthy",
        ])
        .arg("--pstore-dir")
        .arg(&pstore_dir)
        .output()?;

    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: BootAssessment = serde_json::from_slice(&output.stdout)?;
    assert!(matches!(
        parsed,
        BootAssessment::FellBackToLkg {
            ref tx_id,
            ref forensics,
            ..
        } if tx_id == "tx-cli-1" && forensics.artifacts.len() == 1
    ));
    Ok(())
}

#[test]
fn staging_refuses_stems_already_present_as_counted_entries() -> TestResult {
    let esp = TempDir::new("esp-counted")?;
    let entries_dir = esp.path.join("loader/entries");
    fs::create_dir_all(&entries_dir)?;
    fs::write(entries_dir.join("trellis-a+1-1.conf"), "title A attempt\n")?;
    fs::write(
        entries_dir.join("trellis-b+0-2.conf"),
        "title B exhausted\n",
    )?;
    let backend = FsSystemdBootBackend::new(entries_dir.clone());

    for (base, existing) in [
        ("trellis-a.conf", "trellis-a+1-1.conf"),
        ("trellis-b.conf", "trellis-b+0-2.conf"),
    ] {
        match backend.stage_candidate(base, "title Overwrite\n", 2) {
            Err(BootGuardError::EntryAlreadyExists { path }) => {
                assert_eq!(path, entries_dir.join(existing));
            }
            other => return Err(format!("{base}: expected collision, got {other:?}").into()),
        }
    }
    // Nothing was written for the rejected stems.
    assert_eq!(
        backend.list_entries()?,
        vec!["trellis-a+1-1.conf", "trellis-b+0-2.conf"]
    );

    // A distinct stem still stages, and a missing entries dir is created on demand.
    assert_eq!(
        backend.stage_candidate("trellis-c.conf", "title C\n", 3)?,
        "trellis-c+3.conf"
    );
    let fresh = FsSystemdBootBackend::new(esp.path.join("fresh/loader/entries"));
    assert_eq!(
        fresh.stage_candidate("trellis-d.conf", "title D\n", 1)?,
        "trellis-d+1.conf"
    );
    Ok(())
}
