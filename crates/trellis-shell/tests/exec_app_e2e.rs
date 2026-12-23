//! `trellis-shell --exec-app <argv>` runs the app it is handed with exactly that argv.
//!
//! `j4-dmenu-desktop --wrapper "trellis-shell --exec-app"` appends the chosen app's argv, which
//! can contain flags `trellis-shell` itself knows (`--launcher`, `--note`): they must reach the
//! app, not be parsed. Runs only `/bin/sh` from the built binary; touches nothing outside a
//! temporary directory.

use std::process::Command;

#[test]
fn exec_app_passes_the_argv_through_verbatim() -> Result<(), Box<dyn std::error::Error>> {
    let out = Command::new(env!("CARGO_BIN_EXE_trellis-shell"))
        .args([
            "--exec-app",
            "/bin/sh",
            "-c",
            "printf '%s|' \"$@\"",
            "sh",
            "--launcher",
            "two words",
            "",
            "it's;$(x)",
        ])
        .env_remove("WAYLAND_DISPLAY")
        .output()?;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout)?,
        "--launcher|two words||it's;$(x)|"
    );
    Ok(())
}

#[test]
fn exec_app_without_a_program_fails_cleanly() -> Result<(), Box<dyn std::error::Error>> {
    let out = Command::new(env!("CARGO_BIN_EXE_trellis-shell"))
        .arg("--exec-app")
        .env_remove("WAYLAND_DISPLAY")
        .output()?;
    assert!(!out.status.success());
    Ok(())
}
