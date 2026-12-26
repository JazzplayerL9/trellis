//! Which names in a project folder the AI never gets to see or write.
//!
//! What it reads goes to a cloud model, and a project folder also holds things that are not the
//! project: credentials (`.git/config`, `.env`), and files other programs act on by themselves
//! (git hooks, editor tasks). The rule is by name, for every part of a path, so it is easy to
//! explain and easy to predict; it cannot know a password in `notes.txt`. Capitals make no
//! difference. A word like `token` counts wherever it stands alone between `_`, `-`, `.` and
//! spaces, so `api-token.txt` is a secret and `tokenizer.py` is not; `token.rs` is taken for one
//! too, which costs a refusal and no secret.
//!
//! A second, smaller rule covers files that instruct other AI tools ([`instructs_ai`]): they
//! may be read, but a chat must not leave instructions there for the next one. A third is about
//! files that are run although nobody starts them, [`crate::runnable`].

/// Endings of key stores, private keys, environment files and Terraform's state and variables.
const SECRET_ENDINGS: &[&str] = &[
    "env", "pem", "key", "p12", "pfx", "p8", "jks", "keystore", "kdbx", "kdb", "ppk", "gpg", "asc",
    "tfstate", "tfvars", "ovpn",
];

/// Endings that say "another copy of the file before the dot".
const COPY_ENDINGS: &[&str] = &["bak", "backup", "old", "orig", "save", "copy", "tmp", "swp"];

/// Words that name credentials.
const SECRET_WORDS: &[&str] = &[
    "secret",
    "secrets",
    "credential",
    "credentials",
    "password",
    "passwords",
    "passwd",
    "htpasswd",
    "passphrase",
    "token",
    "tokens",
    "netrc",
    "apikey",
    "apikeys",
    "kubeconfig",
    "tfstate",
    "tfvars",
];

/// Pairs of words that do.
const SECRET_PAIRS: &[[&str; 2]] = &[
    ["id", "rsa"],
    ["id", "dsa"],
    ["id", "ecdsa"],
    ["id", "ed25519"],
    ["api", "key"],
    ["api", "keys"],
    ["private", "key"],
    ["service", "account"],
];

/// Whole names that do.
const SECRET_NAMES: &[&str] = &["auth.json", "serviceaccount.json"];

/// Files AI tools read as instructions.
const AI_INSTRUCTIONS: &[&str] = &[
    "claude.md",
    "claude.local.md",
    "agents.md",
    "agents.override.md",
    "gemini.md",
    // Trellis's own: a voice's way of talking goes to the AI.
    "voices.toml",
];

/// Whether `name` (one part of a path) is off limits: not listed, read or written.
#[must_use]
pub fn off_limits(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower.split(['_', '-', '.', ' ']).collect();
    let pair = |found: &[&str]| SECRET_PAIRS.iter().any(|pair| pair == found);
    SECRET_NAMES.contains(&lower.as_str())
        || words.iter().any(|word| SECRET_WORDS.contains(word))
        || words.windows(2).any(pair)
        || has_secret_ending(&lower)
}

fn has_secret_ending(lower: &str) -> bool {
    let mut name = lower.trim_end_matches('~');
    while let Some((before, ending)) = name.rsplit_once('.') {
        if !COPY_ENDINGS.contains(&ending) {
            return SECRET_ENDINGS.contains(&ending);
        }
        name = before;
    }
    false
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
            "server.key.bak",
            "server.pem~",
            "tls.key",
            "app.p12",
            "app.pfx",
            "id_rsa",
            "ID_ED25519.pub",
            "work-id_rsa",
            "secrets.toml",
            "Secret",
            "credentials.json",
            "aws credentials.csv",
            "passwords.txt",
            "db_password.txt",
            "token",
            "api-token.txt",
            "github.token.txt",
            "client_secret_123.json",
            "api_key.txt",
            "service-account.json",
            "my-service_account-prod.json",
            "Auth.json",
            "terraform.tfstate",
            "terraform.tfstate.backup",
            "prod.auto.tfvars",
            "prod.tfvars.json",
            "_netrc",
            "vault.kdbx",
        ] {
            assert!(off_limits(name), "{name}");
        }
        for name in [
            "part.sc",
            "README.md",
            "env",
            "key.sc",
            "key-holder.stl",
            "tokenizer.py",
            "secretary.txt",
            "pem.txt",
            "keyboard",
            "a.env.md",
            "auth.rs",
            "account.rs",
            "service.rs",
            "id.rs",
            "old.bak",
        ] {
            assert!(!off_limits(name), "{name}");
        }
    }

    #[test]
    fn instruction_files_are_known_in_any_case() {
        assert!(instructs_ai("CLAUDE.md") && instructs_ai("Agents.MD"));
        assert!(instructs_ai("voices.toml"));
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
