//! Getting the voice's files, after a click.
//!
//! `trellis-voice-setup --speak` downloads them, checks them against fixed checksums and leaves
//! nothing behind if they do not match. This starts it, shows how far it is and can stop it.

use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use rustix::process::{Pid, Signal, kill_process_group};
use trellis_speak::files::{BYTES, arrived};

/// The download.
#[derive(Debug)]
pub struct Fetch {
    program: PathBuf,
    /// Where the files arrive.
    folder: Option<PathBuf>,
    running: Option<Running>,
}

#[derive(Debug)]
struct Running {
    child: Child,
    errors: JoinHandle<String>,
}

impl Fetch {
    /// The download by `program` to `folder`; nothing is started.
    #[must_use]
    pub const fn new(program: PathBuf, folder: Option<PathBuf>) -> Self {
        Self {
            program,
            folder,
            running: None,
        }
    }

    /// Begins, unless it is under way.
    ///
    /// # Errors
    /// A sentence for the user.
    pub fn start(&mut self) -> Result<(), String> {
        if self.running.is_some() {
            return Ok(());
        }
        let mut child = Command::new(&self.program)
            .arg("--speak")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            // Of its own, so that stopping it stops what it started.
            .process_group(0)
            .spawn()
            .map_err(|e| {
                format!(
                    "The download ({}) does not start: {e}.",
                    self.program.display()
                )
            })?;
        let stderr = child.stderr.take();
        let errors = std::thread::spawn(move || {
            let mut said = Vec::new();
            if let Some(stderr) = stderr {
                // The progress of a whole download is far less.
                let _ = stderr.take(4 * 1024 * 1024).read_to_end(&mut said);
            }
            let said = String::from_utf8_lossy(&said);
            let last = said
                .split(['\n', '\r'])
                .map(str::trim)
                .rfind(|line| !line.is_empty());
            last.unwrap_or_default().to_owned()
        });
        self.running = Some(Running { child, errors });
        Ok(())
    }

    /// How far it is, from 0 to 1; `None` if it is not under way.
    #[must_use]
    pub fn progress(&self) -> Option<f32> {
        self.running.as_ref()?;
        let have = self.folder.as_deref().map_or(0, arrived).min(BYTES);
        #[allow(clippy::cast_precision_loss)] // for a bar on the screen
        Some(have as f32 / BYTES as f32)
    }

    /// How it ended, once.
    pub fn ended(&mut self) -> Option<Result<(), String>> {
        let done = match self.running.as_mut()?.child.try_wait() {
            Ok(None) => return None,
            Ok(Some(status)) => status.success(),
            Err(_) => false,
        };
        let errors = self.running.take()?.errors.join().unwrap_or_default();
        Some(if done {
            Ok(())
        } else {
            Err(format!(
                "The voice could not be fetched, and nothing was kept. {errors}"
            ))
        })
    }

    /// Stops it. What had arrived is deleted.
    pub fn stop(&mut self) {
        let Some(mut running) = self.running.take() else {
            return;
        };
        if let Some(group) = i32::try_from(running.child.id())
            .ok()
            .and_then(Pid::from_raw)
        {
            let _ = kill_process_group(group, Signal::TERM);
        }
        // The script cleans up after itself; it only has to delete a file.
        let _ = running.child.wait();
    }
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::time::{Duration, Instant};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The real script, with a `curl` of our own that never touches the network.
    fn rig(name: &str, curl: &str) -> std::io::Result<(Dir, Fetch)> {
        let dir = std::env::temp_dir().join(format!("ts-fetch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (bin, models) = (dir.join("bin"), dir.join("models"));
        std::fs::create_dir_all(&bin)?;
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/trellis-voice-setup");
        let wrapper = format!(
            "#!/bin/sh\nPATH='{}':\"$PATH\" CADENZIA_MODEL_DIR='{}' exec sh '{}' \"$@\"\n",
            bin.display(),
            models.display(),
            script.display()
        );
        for (file, text) in [("curl", format!("#!/bin/sh\n{curl}\n")), ("setup", wrapper)] {
            std::fs::write(bin.join(file), text)?;
            let all = std::fs::Permissions::from_mode(0o700);
            std::fs::set_permissions(bin.join(file), all)?;
        }
        let fetch = Fetch::new(bin.join("setup"), Some(models));
        Ok((Dir(dir), fetch))
    }

    fn until(mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// The file after `--output`.
    const WRITE: &str = "while [ $# -gt 1 ]; do [ \"$1\" = --output ] && out=$2; shift; done";

    #[test]
    fn a_wrong_file_is_refused_and_nothing_is_left() -> TestResult {
        let (dir, mut fetch) = rig("wrong", &format!("{WRITE}; echo wrong > \"$out\""))?;
        assert_eq!(fetch.progress(), None);
        fetch.start()?;
        let mut end = None;
        assert!(until(|| {
            end = fetch.ended();
            end.is_some()
        }));
        let why = end.and_then(Result::err).unwrap_or_default();
        assert!(why.contains("does not match its checksum"), "{why}");
        assert_eq!(std::fs::read_dir(dir.0.join("models"))?.count(), 0);
        assert_eq!((fetch.progress(), fetch.ended()), (None, None));
        Ok(())
    }

    #[test]
    fn it_can_be_stopped_half_way() -> TestResult {
        let curl = format!("{WRITE}; echo half > \"$out\"; echo $$ > \"$0.pid\"; exec sleep 60");
        let (dir, mut fetch) = rig("stop", &curl)?;
        fetch.start()?;
        fetch.start()?;
        let pid = dir.0.join("bin/curl.pid");
        assert!(until(
            || std::fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n'))
        ));
        assert!(
            fetch
                .progress()
                .is_some_and(|part| part > 0.0 && part < 0.01)
        );
        let began = Instant::now();
        fetch.stop();
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "it did not wait for the download"
        );
        let pid = std::fs::read_to_string(&pid)?;
        assert!(until(
            || !Path::new(&format!("/proc/{}", pid.trim())).exists()
        ));
        assert_eq!(std::fs::read_dir(dir.0.join("models"))?.count(), 0);
        assert_eq!(fetch.progress(), None);
        Ok(())
    }

    #[test]
    fn a_missing_program_is_a_sentence() {
        let mut fetch = Fetch::new("/nonexistent/setup".into(), None);
        assert!(fetch.start().is_err_and(|e| e.contains("does not start")));
        assert_eq!(fetch.progress(), None);
    }
}
