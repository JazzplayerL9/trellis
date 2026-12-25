//! The sandbox finds the runtime and state directories by itself, so that it depends on no other
//! crate. If it ever looked elsewhere than the rest of Trellis, it would guard the wrong sockets.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt as _;
use std::path::PathBuf;

use trellis_proto::xdg::{BaseDir, base_dir_from};
use trellis_sandbox::{HostLayout, SandboxError};

const HOME: &str = "/home/someone";

fn layout(runtime: Option<&OsStr>, state: Option<&OsStr>) -> Result<HostLayout, SandboxError> {
    HostLayout::from_lookup(|name| match name {
        "HOME" => Some(HOME.into()),
        "XDG_RUNTIME_DIR" => runtime.map(Into::into),
        "XDG_STATE_HOME" => state.map(Into::into),
        _ => None,
    })
}

#[test]
fn the_state_directory_is_the_one_trellis_uses() -> Result<(), Box<dyn std::error::Error>> {
    let not_text = OsString::from_vec(b"/state/\xff".to_vec());
    let values = ["/state", "", "relative", " /state"].map(OsString::from);
    for state in values.into_iter().chain([not_text]).map(Some).chain([None]) {
        let theirs = base_dir_from(BaseDir::State, state.clone(), Some(HOME.into()))
            .ok_or("no state directory")?;
        assert_eq!(
            layout(None, state.as_deref())?.sandbox_root,
            theirs.join("trellis/sandboxes"),
            "{state:?}"
        );
    }
    Ok(())
}

#[test]
fn the_runtime_directory_is_the_one_trellis_uses() -> Result<(), Box<dyn std::error::Error>> {
    let fallback = PathBuf::from(format!(
        "/tmp/trellis-{}",
        trellis_proto::runtime_paths::current_euid()?
    ));
    let not_text = OsString::from_vec(b"/run/\xff".to_vec());
    for unusable in [None, Some("".into()), Some("  ".into()), Some(not_text)] {
        assert_eq!(
            layout(unusable.as_deref(), None)?.runtime_dir,
            fallback,
            "{unusable:?}"
        );
    }
    // Taken as it is, like `runtime_paths::runtime_base_dir` does.
    for given in ["/run/user/1000", "relative", " /run"] {
        assert_eq!(
            layout(Some(given.as_ref()), None)?.runtime_dir,
            PathBuf::from(given)
        );
    }
    // And the same as the real thing in whatever environment this test runs in.
    assert_eq!(
        layout(std::env::var_os("XDG_RUNTIME_DIR").as_deref(), None)?.runtime_dir,
        trellis_proto::runtime_paths::runtime_base_dir()?
    );
    Ok(())
}

#[test]
fn a_home_that_is_not_absolute_is_refused() {
    for home in [None, Some("relative")] {
        assert!(matches!(
            HostLayout::from_lookup(|name| (name == "HOME").then_some(home)?.map(Into::into)),
            Err(SandboxError::HostLayout(_))
        ));
    }
}
