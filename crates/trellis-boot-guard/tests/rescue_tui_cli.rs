//! CLI integration test for `trellis-rescue-tui` against an isolated temporary directory.

use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use trellis_proto::TrellisConfig;

#[test]
fn rescue_tui_inspects_pstore_and_rolls_back_corrupt_config()
-> Result<(), Box<dyn std::error::Error>> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root =
        std::env::temp_dir().join(format!("trellis-rescue-cli-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&root);

    let boot = root.join("boot");
    let pstore = root.join("pstore");
    let cfg_dir = root.join("config");
    fs::create_dir_all(boot.join("loader/entries"))?;
    fs::create_dir_all(&pstore)?;
    fs::create_dir_all(&cfg_dir)?;
    fs::write(
        pstore.join("dmesg-ramoops-0"),
        "BUG: unable to handle kernel NULL pointer dereference\n",
    )?;
    let cfg_path = cfg_dir.join("trellis.toml");
    fs::write(&cfg_path, "this is = [broken toml")?;
    let cp_path = root.join("pending_reboot.json");

    let bin = env!("CARGO_BIN_EXE_trellis-rescue-tui");
    let inspect_out = Command::new(bin)
        .args([
            "--boot-root",
            &boot.to_string_lossy(),
            "--checkpoint",
            &cp_path.to_string_lossy(),
            "--pstore-dir",
            &pstore.to_string_lossy(),
            "--config",
            &cfg_path.to_string_lossy(),
            "--non-interactive",
        ])
        .output()?;
    assert!(inspect_out.status.success());
    let stdout = String::from_utf8_lossy(&inspect_out.stdout);
    assert!(stdout.contains("INVALID"), "stdout was: {stdout}");
    assert!(stdout.contains("dmesg-ramoops-0"), "stdout was: {stdout}");

    let rollback_out = Command::new(bin)
        .args([
            "--boot-root",
            &boot.to_string_lossy(),
            "--checkpoint",
            &cp_path.to_string_lossy(),
            "--pstore-dir",
            &pstore.to_string_lossy(),
            "--config",
            &cfg_path.to_string_lossy(),
            "--rollback-config",
        ])
        .output()?;
    assert!(rollback_out.status.success());

    let backups: Vec<_> = fs::read_dir(&cfg_dir)?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("trellis.toml.broken.")
        })
        .collect();
    assert_eq!(backups.len(), 1, "expected exactly one .broken.<ts> backup");

    let restored_raw = fs::read_to_string(&cfg_path)?;
    assert!(TrellisConfig::parse_and_validate(&restored_raw).is_ok());

    let _ = fs::remove_dir_all(&root);
    Ok(())
}
