//! `trellis-speak --say` hands its text to the session's voice as an announcement.

use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use trellis_proto::speech::SpeechRequest;
use trellis_speak::share::Ownership;

/// A private runtime folder, removed even when the test fails.
struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn say_passes_its_text_on_as_an_announcement() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Dir(std::env::temp_dir().join(format!("trellis-say-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0)?;
    std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700))?;
    // This test is the voice, so the program neither loads a model nor plays anything.
    let voice = Ownership::claim(&dir.0)?.ok_or("nobody else speaks")?;
    let (tx, rx) = mpsc::channel();
    voice.listen(move |request, _| {
        let _ = tx.send(request);
    })?;
    let status = Command::new(env!("CARGO_BIN_EXE_trellis-speak"))
        .args(["--player", "true", "--say", "Build done."])
        .env("XDG_RUNTIME_DIR", &dir.0)
        .status()?;
    assert!(status.success());
    let want = SpeechRequest::Say {
        text: "Build done.".into(),
        announcement: true,
    };
    assert_eq!(rx.recv_timeout(Duration::from_secs(10))?, want);
    Ok(())
}
