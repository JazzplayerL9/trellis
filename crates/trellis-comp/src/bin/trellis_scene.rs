//! # `trellis-scene` — set the desktop up for a kind of work
//!
//! `trellis-scene [list | start NAME | save NAME | add NAME FILE]` lists the scenes in
//! `~/.config/trellis/scenes`, asks the running compositor to start one or to make one of what is
//! open, or writes a file into one; see [`trellis_comp::scenes`].

use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

/// How long to wait for the compositor (it looks at least every 250 ms).
const WAIT: Duration = Duration::from_secs(5);

fn run(args: &[String]) -> Result<String, String> {
    let config = trellis_comp::runtime_config::default_user_config_path()
        .ok_or("error: no configuration folder\n")?;
    let folder = config.parent().ok_or("error: no configuration folder\n")?;
    let runtime = trellis_proto::runtime_paths::runtime_base_dir()
        .map_err(|err| format!("error: no runtime directory: {err}\n"))?;
    let scenes = trellis_proto::scene::scenes_dir(folder);
    trellis_comp::scenes::run_cli(args, &scenes, &runtime, WAIT)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (written, code) = match run(&args) {
        Ok(text) => (std::io::stdout().write_all(text.as_bytes()), 0),
        Err(text) => (std::io::stderr().write_all(text.as_bytes()), 1),
    };
    ExitCode::from(if written.is_ok() { code } else { 1 })
}
