//! The worker's own copy of the project, and how its commits reach the user's repository.
//!
//! The worker edits a **separate clone** of the project (`checkouts/<session>/` in the
//! project's store folder), on the session's branch. When a batch ends, [`publish`] fetches that
//! one branch into the user's repository, where it waits for review.
//!
//! # Why not `git worktree`
//! A linked worktree shares the project's `.git` folder, so a worker that may commit may also
//! write there. Claude Code's sandbox documentation names the danger ("Git data written inside
//! the sandbox"): a planted hook, configuration or attribute runs a program outside the sandbox
//! the next time anyone uses git in the project. With a clone, nothing the worker can write is
//! ever read as configuration by the user's git:
//! * objects are copied, not hard-linked: a link would let the worker rewrite the user's own
//!   history in place;
//! * the clone has no remote, so it does not even name the user's repository;
//! * after it is made, Trellis runs no git command *in* it. It fetches *from* it, which git
//!   documents as the way to read a repository someone else wrote (`gitsecurityboundary(7)`:
//!   `upload-pack` ignores dangerous configuration there), and has git check what arrives
//!   (`fetch.fsckObjects`);
//! * only a fast-forward is accepted, so commits the user already has cannot be replaced.
//!
//! What it costs: a full copy of the branch's history per session (the last two are kept), and commits the user makes
//! meanwhile are not in it until a new session starts. As with a worktree, uncommitted changes,
//! submodules and ignored files (such as `target/`) are not carried over.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::WorkshopError;
use crate::store::{Session, Store};

/// Files Claude Code's sandbox covers with `/dev/null` in the working folder, so that nobody can
/// plant them. Git sees each as an untracked file it cannot read, and `git add -A` fails (seen
/// with 2.1.357 for `.bash_profile`). They are excluded in the clone, which changes nothing for
/// files the project already tracks. The names are those of Anthropic's published
/// `sandbox-runtime` and the shells' other startup files; one that is missing here only means
/// that the worker has to add its files by name, as it is told to.
const COVERED: [&str; 17] = [
    ".bash_login",
    ".bash_logout",
    ".bash_profile",
    ".bashrc",
    ".claude",
    ".gitconfig",
    ".gitmodules",
    ".idea",
    ".mcp.json",
    ".profile",
    ".ripgreprc",
    ".vscode",
    ".zlogin",
    ".zlogout",
    ".zprofile",
    ".zshenv",
    ".zshrc",
];

/// Runs git in the *user's* repository (never in the worker's clone).
async fn git(root: &Path, args: &[&str]) -> Result<String, WorkshopError> {
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| WorkshopError::Git(format!("cannot run git: {e}")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(WorkshopError::Git(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Where `session` works: one folder per session, so a new session never meets an old one's
/// leftovers.
#[must_use]
pub fn checkout_dir(store: &Store, root: &Path, session: &Session) -> PathBuf {
    let name = session.branch.rsplit('/').next().unwrap_or_default();
    store.project_dir(root).join("checkouts").join(name)
}

fn branch_ref(session: &Session) -> String {
    format!("refs/heads/{}", session.branch)
}

/// The commit the session's branch is at in the user's repository.
///
/// # Errors
/// Returns [`WorkshopError::Git`] if there is no such branch.
pub async fn tip(root: &Path, session: &Session) -> Result<String, WorkshopError> {
    git(root, &["rev-parse", "--verify", &branch_ref(session)]).await
}

/// The session's clone, making it (and the branch, at the project's current `HEAD`) if needed.
///
/// # Errors
/// Returns [`WorkshopError::Git`] if the project is not a git repository or git refuses, or
/// [`WorkshopError::Store`] if the folder cannot be made.
pub async fn ensure(
    store: &Store,
    root: &Path,
    session: &Session,
) -> Result<PathBuf, WorkshopError> {
    let dir = checkout_dir(store, root, session);
    if tip(root, session).await.is_err() {
        git(root, &["branch", "--no-track", &session.branch, "HEAD"]).await?;
    }
    if dir.exists() {
        return Ok(dir);
    }
    let io = |e: std::io::Error| WorkshopError::Store(format!("{}: {e}", dir.display()));
    // Made under another name and renamed when complete, so half a clone is never used.
    let partial = dir.with_extension("partial");
    if partial.exists() {
        std::fs::remove_dir_all(&partial).map_err(io)?;
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    let (from, to) = (root.to_string_lossy(), partial.to_string_lossy());
    git(
        root,
        &[
            "clone",
            "--quiet",
            "--no-hardlinks",
            "--single-branch",
            "--no-tags",
            "--branch",
            &session.branch,
            "--",
            &from,
            &to,
        ],
    )
    .await?;
    git(&partial, &["remote", "remove", "origin"]).await?;
    let info = partial.join(".git/info");
    std::fs::create_dir_all(&info).map_err(io)?;
    let names = COVERED.map(|name| format!("/{name}"));
    std::fs::write(info.join("exclude"), names.join("\n") + "\n").map_err(io)?;
    std::fs::rename(&partial, &dir).map_err(io)?;
    remove_old(&dir);
    Ok(dir)
}

/// Replaces the session's clone with a new one from the user's repository, at the same path.
///
/// A run that was stopped may have committed something there, which must not be published with
/// the work of the run that follows it.
///
/// # Errors
/// Returns [`WorkshopError::Store`] if the old clone cannot be removed, or as [`ensure`] does.
pub async fn renew(store: &Store, root: &Path, session: &Session) -> Result<(), WorkshopError> {
    let dir = checkout_dir(store, root, session);
    std::fs::remove_dir_all(&dir)
        .map_err(|e| WorkshopError::Store(format!("{}: {e}", dir.display())))?;
    ensure(store, root, session).await.map(drop)
}

/// Removes the clones of earlier sessions except the last one, whose commits may still be
/// wanted if they could not be fetched. Each can hold gigabytes of build output. Best effort.
fn remove_old(current: &Path) {
    let Some(entries) = current.parent().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return;
    };
    let mut others: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path != current)
        .collect();
    // Named by date and time.
    others.sort();
    others.pop();
    for path in others {
        if let Err(e) = std::fs::remove_dir_all(&path) {
            tracing::warn!("cannot remove {}: {e}", path.display());
        }
    }
}

/// Brings the session's branch from the clone at `checkout` into the user's repository and
/// returns how many commits it gained since `start`.
///
/// # Errors
/// Returns [`WorkshopError::Git`] if the clone is no longer a plain repository, or git refuses
/// the branch (damaged objects, or it no longer continues the user's branch).
pub async fn publish(
    root: &Path,
    checkout: &Path,
    session: &Session,
    start: &str,
) -> Result<usize, WorkshopError> {
    let plain = std::fs::symlink_metadata(checkout.join(".git")).is_ok_and(|m| m.is_dir());
    if !plain {
        return Err(WorkshopError::Git(format!(
            "{} is no longer a plain repository; nothing was taken from it",
            checkout.display()
        )));
    }
    let branch = branch_ref(session);
    let from = checkout.to_string_lossy();
    // No leading `+`: only a fast-forward is taken.
    let refspec = format!("{branch}:{branch}");
    git(
        root,
        &[
            "-c",
            "fetch.fsckObjects=true",
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--",
            &from,
            &refspec,
        ],
    )
    .await
    .map_err(|e| {
        WorkshopError::Git(format!(
            "the worker's commits stay in {}: {e}",
            checkout.display()
        ))
    })?;
    let range = format!("{start}..{branch}");
    Ok(git(root, &["rev-list", "--count", &range])
        .await?
        .parse()
        .unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_two_clones_are_kept() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-checkouts-{}", std::process::id()));
        for name in ["2026-01-01-1", "2026-01-02-1", "2026-01-03-1"] {
            std::fs::create_dir_all(dir.join(name).join(".git"))?;
        }
        remove_old(&dir.join("2026-01-03-1"));
        let mut left: Vec<_> = std::fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["2026-01-02-1", "2026-01-03-1"]);
        std::fs::remove_dir_all(&dir)
    }
}
