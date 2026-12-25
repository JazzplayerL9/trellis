//! Finding the programs that hear the user.
//!
//! `$PATH` often starts with a folder the user may write to, and so may anything that runs as
//! them: a `pw-record` put there would get the microphone from then on. These programs are
//! therefore looked for in the system's folders. Only a name the user set in the config is also
//! looked for in `$PATH`.
//!
//! # Research
//! `sudo`'s `secure_path` and `systemd`'s fixed default `PATH` for units (`systemd.exec(5)`)
//! exist for the same reason.

use std::path::Path;

/// Where the package manager puts programs; only root can write there.
const FOLDERS: [&str; 2] = ["/usr/bin", "/usr/local/bin"];

/// The path of the system program `name`: where it is, or else where it should be.
#[must_use]
pub fn system(name: &str) -> String {
    FOLDERS
        .iter()
        .map(|folder| format!("{folder}/{name}"))
        .find(|path| Path::new(path).is_file())
        .unwrap_or_else(|| format!("/usr/bin/{name}"))
}

/// What to run for `word`, the program in a command from the config. `usual` is the name in the
/// default config, which nobody chose.
#[must_use]
pub fn configured(word: &str, usual: &str) -> String {
    if word.contains('/') {
        return word.to_owned();
    }
    let path = system(word);
    if word == usual || Path::new(&path).is_file() {
        path
    } else {
        word.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_nobody_chose_is_only_looked_for_in_the_system() {
        assert_eq!(system("sh"), "/usr/bin/sh");
        assert_eq!(system("trellis-none"), "/usr/bin/trellis-none");
        assert_eq!(
            configured("trellis-none", "trellis-none"),
            "/usr/bin/trellis-none"
        );
        assert_eq!(configured("trellis-none", "whisper-cli"), "trellis-none");
        assert_eq!(configured("sh", "whisper-cli"), "/usr/bin/sh");
        assert_eq!(configured("/opt/sh", "whisper-cli"), "/opt/sh");
    }
}
