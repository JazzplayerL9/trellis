//! XDG Base Directory resolution shared by every Trellis binary.
//!
//! Follows the [XDG Base Directory specification]: `$XDG_CONFIG_HOME`, `$XDG_STATE_HOME`
//! and `$XDG_DATA_HOME` are used only when set to an **absolute** path (a relative or empty value is ignored, as the
//! specification requires), otherwise `$HOME/.config` / `$HOME/.local/state`. `HOME` must
//! itself be absolute to be used.
//!
//! Before this module each crate had its own copy, and they disagreed: some accepted relative
//! values, one trimmed whitespace. Keep new path logic here so they cannot drift again.
//!
//! [XDG Base Directory specification]: https://specifications.freedesktop.org/basedir-spec/latest/

use std::ffi::OsString;
use std::path::PathBuf;

/// Which XDG base directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseDir {
    /// `$XDG_CONFIG_HOME`, default `$HOME/.config`: user-edited settings.
    Config,
    /// `$XDG_STATE_HOME`, default `$HOME/.local/state`: data that persists but isn't config
    /// (queues, checkpoints, sandboxes).
    State,
    /// `$XDG_DATA_HOME`, default `$HOME/.local/share`: the user's own data (the tool archive).
    Data,
}

impl BaseDir {
    /// The environment variable naming this directory.
    #[must_use]
    pub const fn env_var(self) -> &'static str {
        match self {
            Self::Config => "XDG_CONFIG_HOME",
            Self::State => "XDG_STATE_HOME",
            Self::Data => "XDG_DATA_HOME",
        }
    }

    /// The default location relative to `$HOME`.
    #[must_use]
    pub const fn home_default(self) -> &'static str {
        match self {
            Self::Config => ".config",
            Self::State => ".local/state",
            Self::Data => ".local/share",
        }
    }
}

/// The base directory from explicit values (pure; see the module docs for the rules).
#[must_use]
pub fn base_dir_from(
    kind: BaseDir,
    xdg: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    xdg.map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            home.map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|h| h.join(kind.home_default()))
        })
}

/// The base directory from the process environment.
#[must_use]
pub fn base_dir(kind: BaseDir) -> Option<PathBuf> {
    base_dir_from(
        kind,
        std::env::var_os(kind.env_var()),
        std::env::var_os("HOME"),
    )
}

/// `<base>/trellis/<relative>` from explicit values.
#[must_use]
pub fn trellis_path_from(
    kind: BaseDir,
    relative: &str,
    xdg: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    base_dir_from(kind, xdg, home).map(|base| base.join("trellis").join(relative))
}

/// `<base>/trellis/<relative>` from the process environment, for example
/// `trellis_path(BaseDir::Config, "mcp.toml")`.
#[must_use]
pub fn trellis_path(kind: BaseDir, relative: &str) -> Option<PathBuf> {
    base_dir(kind).map(|base| base.join("trellis").join(relative))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(kind: BaseDir, x: Option<&str>, h: Option<&str>) -> Option<PathBuf> {
        trellis_path_from(kind, "f.toml", x.map(Into::into), h.map(Into::into))
    }

    #[test]
    fn absolute_xdg_wins_and_relative_or_empty_is_ignored() {
        for kind in [BaseDir::Config, BaseDir::State, BaseDir::Data] {
            let fallback = PathBuf::from("/h")
                .join(kind.home_default())
                .join("trellis/f.toml");
            assert_eq!(
                p(kind, Some("/x"), Some("/h")),
                Some(PathBuf::from("/x/trellis/f.toml"))
            );
            assert_eq!(
                p(kind, Some("/x"), None),
                Some(PathBuf::from("/x/trellis/f.toml"))
            );
            assert_eq!(p(kind, Some("rel"), Some("/h")), Some(fallback.clone()));
            assert_eq!(p(kind, Some(""), Some("/h")), Some(fallback.clone()));
            assert_eq!(p(kind, None, Some("/h")), Some(fallback));
        }
    }

    #[test]
    fn home_must_be_absolute() {
        assert_eq!(p(BaseDir::Config, None, None), None);
        assert_eq!(p(BaseDir::Config, None, Some("")), None);
        assert_eq!(p(BaseDir::State, Some("rel"), Some("relhome")), None);
    }

    #[test]
    fn names_match_the_specification() {
        assert_eq!(BaseDir::Config.env_var(), "XDG_CONFIG_HOME");
        assert_eq!(BaseDir::State.env_var(), "XDG_STATE_HOME");
        assert_eq!(BaseDir::Config.home_default(), ".config");
        assert_eq!(BaseDir::State.home_default(), ".local/state");
    }
}
