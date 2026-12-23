//! The `[ai]` section of the user's Trellis config, as `trellis-ai` reads it.
//!
//! The section lives in the one Trellis config file (`$XDG_CONFIG_HOME/trellis/trellis.toml`,
//! else `config.toml`, the same lookup as the compositor's `runtime_config`), where the
//! compositor validates it along with everything else, so a typo is caught on reload like any
//! other. `trellis-ai` reads only this section, so a mistake elsewhere in the file (or a
//! section this build doesn't know yet) never stops the AI from answering.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use trellis_proto::config::AiConfig;

/// The config file to read: `trellis.toml` if it exists, else `config.toml` if that exists,
/// else `trellis.toml` (absent, so defaults apply).
#[must_use]
pub fn user_config_path() -> Option<PathBuf> {
    let dir = trellis_proto::xdg::base_dir(trellis_proto::xdg::BaseDir::Config)?.join("trellis");
    let primary = dir.join("trellis.toml");
    let fallback = dir.join("config.toml");
    Some(if !primary.exists() && fallback.exists() {
        fallback
    } else {
        primary
    })
}

#[derive(Debug, Default, Deserialize)]
struct OnlyAi {
    #[serde(default)]
    ai: AiConfig,
}

/// The `[ai]` section of `text`, validated.
///
/// # Errors
/// A sentence naming the TOML or validation problem.
pub fn parse_ai_config(text: &str) -> Result<AiConfig, String> {
    let parsed: OnlyAi = toml::from_str(text).map_err(|e| e.to_string())?;
    parsed.ai.validate().map_err(|e| e.to_string())?;
    Ok(parsed.ai)
}

/// The `[ai]` section of the file at `path`; defaults when the file doesn't exist.
///
/// # Errors
/// A sentence if the file can't be read or its `[ai]` section is invalid.
pub fn load_ai_config(path: &Path) -> Result<AiConfig, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_ai_config(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AiConfig::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::config::AiProvider;

    #[test]
    fn only_the_ai_section_matters() -> Result<(), String> {
        assert_eq!(parse_ai_config("")?, AiConfig::default());
        let ai = parse_ai_config(
            "[future_section]\nx = 1\n[bar]\nheight_px = 9999\n[ai]\nproviders = [\"local\"]\n",
        )?;
        assert_eq!(ai.providers, [AiProvider::Local]);
        assert!(parse_ai_config("[ai]\nproviders = []\n").is_err());
        assert!(parse_ai_config("[ai\n").is_err());
        Ok(())
    }

    #[test]
    fn a_missing_file_means_defaults() -> Result<(), String> {
        assert_eq!(
            load_ai_config(Path::new("/nonexistent/trellis-ai/trellis.toml"))?,
            AiConfig::default()
        );
        Ok(())
    }
}
