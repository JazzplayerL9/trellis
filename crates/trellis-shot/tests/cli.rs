//! `trellis-shot` command-line behaviour that needs no compositor: exit codes and messages.
//! Captures against a real headless compositor are tested in
//! `crates/trellis-comp/tests/capture_e2e.rs`.

use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn shot() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trellis-shot"))
}

fn scratch(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("trellis-shot-cli-{}-{name}", std::process::id()))
}

#[test]
fn a_missing_capture_socket_means_no_session() -> TestResult {
    let out = shot()
        .args(["--output", "HEADLESS-0", "--socket"])
        .arg(scratch("absent.sock"))
        .output()?;
    assert_eq!(out.status.code(), Some(4));
    assert!(String::from_utf8(out.stderr)?.contains("no capture socket"));
    assert!(out.stdout.is_empty(), "nothing is written on failure");
    Ok(())
}

#[test]
fn the_focused_window_needs_a_supervisor() -> TestResult {
    let out = shot()
        .arg("--supervisor-socket")
        .arg(scratch("no-supervisor.sock"))
        .arg("--socket")
        .arg(scratch("absent.sock"))
        .output()?;
    assert_eq!(out.status.code(), Some(4));
    assert!(String::from_utf8(out.stderr)?.contains("no supervisor"));
    Ok(())
}

#[test]
fn window_and_output_are_exclusive() -> TestResult {
    let out = shot().args(["--window", "1", "--output", "X"]).output()?;
    assert_eq!(out.status.code(), Some(2));
    Ok(())
}
