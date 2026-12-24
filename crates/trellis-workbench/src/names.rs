//! Which names in a project folder the AI never gets to see or write.
//!
//! What it reads goes to a cloud model, and a project folder also holds things that are not the
//! project: credentials (`.git/config`, `.env`), and files other programs act on by themselves
//! (git hooks, editor tasks). The rule is by name, for every part of a path, so it is easy to
//! explain and easy to predict; it cannot know a password in `notes.txt`. Capitals make no
//! difference.
//!
//! A second, smaller rule covers files that instruct other AI tools ([`instructs_ai`]): they
//! may be read, but a chat must not leave instructions there for the next one.

/// Endings of key stores, private keys and environment files.
const SECRET_ENDINGS: &[&str] = &[
    "env", "pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "ppk", "gpg",
];

/// Names that hold credentials, whatever their ending.
const SECRET_STEMS: &[&str] = &[
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "secret",
    "secrets",
    "credential",
    "credentials",
    "password",
    "passwords",
    "passwd",
    "token",
    "tokens",
    "netrc",
    "_netrc",
];

/// Files AI tools read as instructions.
const AI_INSTRUCTIONS: &[&str] = &[
    "claude.md",
    "claude.local.md",
    "agents.md",
    "agents.override.md",
    "gemini.md",
];

/// Whether `name` (one part of a path) is off limits: not listed, read or written.
#[must_use]
pub fn off_limits(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_lowercase();
    let stem = lower.split('.').next().unwrap_or_default();
    let ending = lower.rsplit_once('.').map(|(_, ending)| ending);
    SECRET_STEMS.contains(&stem) || ending.is_some_and(|e| SECRET_ENDINGS.contains(&e))
}

/// Whether other AI tools take `name` as instructions, so that it may be read but not written.
#[must_use]
pub fn instructs_ai(name: &str) -> bool {
    AI_INSTRUCTIONS.contains(&name.to_lowercase().as_str())
}

/// Whether `bytes` hold a private key in PEM form, which is kept back under any name.
#[must_use]
pub fn holds_private_key(bytes: &[u8]) -> bool {
    const MARK: &[u8] = b"PRIVATE KEY-----";
    bytes.windows(MARK.len()).any(|window| window == MARK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_and_hidden_names_are_off_limits() {
        for name in [
            ".git",
            ".env",
            ".ENV.local",
            ".ssh",
            "..x",
            "prod.env",
            "server.PEM",
            "tls.key",
            "id_rsa",
            "ID_ED25519.pub",
            "secrets.toml",
            "Secret",
            "credentials.json",
            "passwords.txt",
            "token",
            "vault.kdbx",
        ] {
            assert!(off_limits(name), "{name}");
        }
        for name in [
            "part.sc",
            "README.md",
            "env",
            "key.sc",
            "tokenizer.py",
            "secretary.txt",
            "pem.txt",
            "keyboard",
            "a.env.md",
        ] {
            assert!(!off_limits(name), "{name}");
        }
    }

    #[test]
    fn instruction_files_are_known_in_any_case() {
        assert!(instructs_ai("CLAUDE.md") && instructs_ai("Agents.MD"));
        assert!(!instructs_ai("README.md") && !instructs_ai("CLAUDE.md.txt"));
    }

    #[test]
    fn a_private_key_is_found_in_the_text() {
        assert!(holds_private_key(
            b"x\n-----BEGIN OPENSSH PRIVATE KEY-----\nabc"
        ));
        assert!(!holds_private_key(b"-----BEGIN PUBLIC KEY-----"));
        assert!(!holds_private_key(b""));
    }
}
