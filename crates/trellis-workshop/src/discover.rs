//! Working out which project a window belongs to from its process, not its title.
//!
//! The compositor publishes each window's client process id ([`WindowSummary::pid`]). From
//! that process, and from its descendants (a terminal's shell, an editor launched from it,
//! a game started by `cargo run`), this module collects evidence and finds the git repository
//! it points into. The evidence, strongest first:
//!
//! 1. **Executable:** the binary itself lives in a repository (`target/debug/game`).
//! 2. **Working directory:** the process was started inside a repository.
//! 3. **Open files:** the process holds files open inside a repository (a DAW session, a CAD
//!    design, a document). The repository with the most open files wins.
//! 4. **Command-line paths:** an argument names a path inside a repository.
//! 5. **Learned:** the user once said which project this application belongs to; the answer
//!    is remembered per `app_id` (see [`crate::store::Store::learn`]).
//!
//! The home directory and `/` are never projects, even if they are git repositories (a
//! dotfiles repo would otherwise claim every window).
//!
//! [`WindowSummary::pid`]: trellis_proto::state::WindowSummary::pid

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Most descendant processes inspected per window, so a build farm under a terminal cannot
/// make discovery slow.
pub const MAX_DESCENDANTS: usize = 64;

/// Most open descriptors inspected per process.
pub const MAX_OPEN_FILES: usize = 512;

/// What is known about one process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessFacts {
    /// Its process id.
    pub pid: u32,
    /// `/proc/<pid>/exe`.
    pub exe: Option<PathBuf>,
    /// `/proc/<pid>/cwd`.
    pub cwd: Option<PathBuf>,
    /// Regular files it holds open.
    pub open_files: Vec<PathBuf>,
    /// Absolute paths named on its command line.
    pub arg_paths: Vec<PathBuf>,
}

/// Why a project was chosen.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// The user named the project.
    Explicit,
    /// The process's executable is in the repository.
    Executable,
    /// The process's working directory is in the repository.
    WorkingDirectory,
    /// The process has files open in the repository.
    OpenFiles,
    /// The process's command line names a path in the repository.
    CommandLine,
    /// Remembered from an earlier explicit answer for the same application.
    Learned,
}

/// A project and the evidence for it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectMatch {
    /// The repository root.
    pub root: PathBuf,
    /// Why.
    pub evidence: Evidence,
    /// Which process supplied the evidence.
    pub pid: Option<u32>,
}

/// Finds the repository containing `path`: the nearest ancestor with a `.git` entry (a
/// directory, or a file for worktrees and submodules), excluding `/` and `home`.
#[must_use]
pub fn repo_root(path: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let start = if path.is_dir() { path } else { path.parent()? };
    start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .filter(|root| root.parent().is_some() && Some(*root) != home)
        .map(Path::to_path_buf)
}

/// Picks the project from facts about a window's process tree (the window's own process
/// first). Pure apart from the `.git` lookups done by `root_of`.
pub fn identify<F>(processes: &[ProcessFacts], root_of: F) -> Option<ProjectMatch>
where
    F: Fn(&Path) -> Option<PathBuf>,
{
    let pick = |evidence: Evidence, paths: &dyn Fn(&ProcessFacts) -> Vec<PathBuf>| {
        processes.iter().find_map(|p| {
            paths(p)
                .iter()
                .find_map(|path| root_of(path))
                .map(|root| ProjectMatch {
                    root,
                    evidence,
                    pid: Some(p.pid),
                })
        })
    };
    if let Some(found) = pick(Evidence::Executable, &|p| p.exe.iter().cloned().collect()) {
        return Some(found);
    }
    if let Some(found) = pick(Evidence::WorkingDirectory, &|p| {
        p.cwd.iter().cloned().collect()
    }) {
        return Some(found);
    }
    let mut counts: BTreeMap<PathBuf, (usize, u32)> = BTreeMap::new();
    for process in processes {
        for file in &process.open_files {
            if let Some(root) = root_of(file) {
                let entry = counts.entry(root).or_insert((0, process.pid));
                entry.0 = entry.0.saturating_add(1);
            }
        }
    }
    // Most files wins; ties go to the lexically first root, so the answer is stable.
    if let Some((root, (_, pid))) = counts
        .into_iter()
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then_with(|| b.0.cmp(&a.0)))
    {
        return Some(ProjectMatch {
            root,
            evidence: Evidence::OpenFiles,
            pid: Some(pid),
        });
    }
    pick(Evidence::CommandLine, &|p| p.arg_paths.clone())
}

/// Reads what `/proc` says about `pid`. Unreadable entries are simply absent.
#[must_use]
pub fn process_facts(pid: u32) -> ProcessFacts {
    let base = PathBuf::from(format!("/proc/{pid}"));
    let open_files = std::fs::read_dir(base.join("fd"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .take(MAX_OPEN_FILES)
                .filter_map(|e| std::fs::read_link(e.path()).ok())
                .filter(|p| p.is_absolute() && p.is_file())
                .collect()
        })
        .unwrap_or_default();
    let arg_paths = std::fs::read(base.join("cmdline"))
        .map(|raw| {
            raw.split(|b| *b == 0)
                .skip(1)
                .filter_map(|arg| std::str::from_utf8(arg).ok())
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.exists())
                .collect()
        })
        .unwrap_or_default();
    ProcessFacts {
        pid,
        exe: std::fs::read_link(base.join("exe")).ok(),
        cwd: std::fs::read_link(base.join("cwd")).ok(),
        open_files,
        arg_paths,
    }
}

/// Parent process id from the contents of `/proc/<pid>/stat`. The command name in field 2 may
/// contain spaces and parentheses, so parsing starts after the *last* `)`.
#[must_use]
pub fn parent_from_stat(stat: &str) -> Option<u32> {
    let rest = stat.get(stat.rfind(')')?.saturating_add(1)..)?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse().ok()
}

/// `root` and its descendants, breadth first (closest first), at most `limit` processes.
#[must_use]
pub fn process_tree(root: u32, parents: &BTreeMap<u32, u32>, limit: usize) -> Vec<u32> {
    let mut order = vec![root];
    let mut index = 0;
    while let Some(&current) = order.get(index) {
        if order.len() >= limit {
            break;
        }
        for (child, _) in parents.iter().filter(|(_, parent)| **parent == current) {
            if order.len() >= limit {
                break;
            }
            if !order.contains(child) {
                order.push(*child);
            }
        }
        index = index.saturating_add(1);
    }
    order
}

/// Every process's parent, read from `/proc`.
#[must_use]
pub fn parent_map() -> BTreeMap<u32, u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return BTreeMap::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            Some((pid, parent_from_stat(&stat)?))
        })
        .collect()
}

/// Identifies the project of the window owned by `pid`, looking at it and its descendants.
#[must_use]
pub fn project_of_process(pid: u32, home: Option<&Path>) -> Option<ProjectMatch> {
    let tree = process_tree(pid, &parent_map(), MAX_DESCENDANTS);
    let facts: Vec<ProcessFacts> = tree.into_iter().map(process_facts).collect();
    identify(&facts, |path| repo_root(path, home))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn roots(path: &Path) -> Option<PathBuf> {
        // Two fake repositories: /work/game and /work/song.
        ["/work/game", "/work/song"]
            .into_iter()
            .map(Path::new)
            .find(|root| path.starts_with(root))
            .map(Path::to_path_buf)
    }

    fn facts(pid: u32) -> ProcessFacts {
        ProcessFacts {
            pid,
            ..ProcessFacts::default()
        }
    }

    #[test]
    fn evidence_is_ranked() {
        let mut game = facts(10);
        game.exe = Some("/work/game/target/debug/game".into());
        game.cwd = Some("/work/song".into());
        let found = identify(&[game.clone()], roots);
        assert_eq!(
            found.map(|m| (m.root, m.evidence)),
            Some(("/work/game".into(), Evidence::Executable))
        );

        // An installed binary started in a repository: the working directory decides.
        game.exe = Some("/usr/bin/game".into());
        let found = identify(&[game], roots);
        assert_eq!(found.map(|m| m.evidence), Some(Evidence::WorkingDirectory));

        // A terminal (nothing useful itself) whose child shell works in a repository.
        let terminal = facts(1);
        let mut shell = facts(2);
        shell.cwd = Some("/work/song/src".into());
        let found = identify(&[terminal, shell], roots);
        assert_eq!(
            found.map(|m| (m.root, m.pid)),
            Some(("/work/song".into(), Some(2)))
        );
    }

    #[test]
    fn open_files_vote_and_command_line_is_last() {
        let mut daw = facts(5);
        daw.exe = Some("/usr/bin/daw".into());
        daw.cwd = Some("/home/u".into());
        daw.open_files = vec![
            "/work/game/a.wav".into(),
            "/work/song/mix.rpp".into(),
            "/work/song/stems/bass.wav".into(),
        ];
        daw.arg_paths = vec!["/work/game/x".into()];
        let found = identify(&[daw.clone()], roots);
        assert_eq!(
            found.map(|m| (m.root, m.evidence)),
            Some(("/work/song".into(), Evidence::OpenFiles))
        );

        daw.open_files.clear();
        let found = identify(&[daw.clone()], roots);
        assert_eq!(
            found.map(|m| (m.root, m.evidence)),
            Some(("/work/game".into(), Evidence::CommandLine))
        );

        daw.arg_paths.clear();
        assert_eq!(identify(&[daw], roots), None);
        assert_eq!(identify(&[], roots), None);
    }

    #[test]
    fn open_file_ties_break_stably() {
        let mut p = facts(1);
        p.open_files = vec!["/work/song/a".into(), "/work/game/b".into()];
        let first = identify(&[p.clone()], roots).map(|m| m.root);
        p.open_files.reverse();
        assert_eq!(identify(&[p], roots).map(|m| m.root), first);
        assert_eq!(first, Some("/work/game".into()));
    }

    #[test]
    fn stat_parsing_survives_hostile_command_names() {
        assert_eq!(parent_from_stat("42 (bash) S 7 42 42 0"), Some(7));
        assert_eq!(parent_from_stat("42 (we (ird) ) name) R 99 1"), Some(99));
        assert_eq!(parent_from_stat("42 bash S 7"), None);
        assert_eq!(parent_from_stat("42 (x) S"), None);
        assert_eq!(parent_from_stat(""), None);
    }

    #[test]
    fn process_tree_is_breadth_first_and_bounded() {
        let parents: BTreeMap<u32, u32> = [(2, 1), (3, 1), (4, 2), (5, 4), (9, 8)]
            .into_iter()
            .collect();
        assert_eq!(process_tree(1, &parents, 10), [1, 2, 3, 4, 5]);
        assert_eq!(process_tree(1, &parents, 3), [1, 2, 3]);
        assert_eq!(process_tree(8, &parents, 10), [8, 9]);
        assert_eq!(process_tree(7, &parents, 10), [7]);
        // A cycle (impossible in /proc, but parsed data is untrusted) still terminates.
        let cyclic: BTreeMap<u32, u32> = [(1, 2), (2, 1)].into_iter().collect();
        assert_eq!(process_tree(1, &cyclic, 10), [1, 2]);
    }

    #[test]
    fn repo_root_finds_git_and_skips_home_and_root() -> TestResult {
        let base =
            std::env::temp_dir().join(format!("trellis-workshop-discover-{}", std::process::id()));
        let repo = base.join("home/proj");
        std::fs::create_dir_all(repo.join("src/deep"))?;
        std::fs::create_dir_all(repo.join(".git"))?;
        std::fs::write(repo.join("src/deep/file.rs"), "")?;
        let home = base.join("home");
        assert_eq!(
            repo_root(&repo.join("src/deep/file.rs"), Some(&home)),
            Some(repo.clone())
        );
        assert_eq!(
            repo_root(&repo.join("src"), Some(&home)),
            Some(repo.clone())
        );
        // A worktree marks itself with a `.git` *file*.
        let worktree = base.join("home/wt");
        std::fs::create_dir_all(&worktree)?;
        std::fs::write(worktree.join(".git"), "gitdir: elsewhere\n")?;
        assert_eq!(repo_root(&worktree, Some(&home)), Some(worktree.clone()));
        // A dotfiles repository at $HOME is never a project.
        std::fs::create_dir_all(home.join(".git"))?;
        std::fs::create_dir_all(home.join("notes"))?;
        assert_eq!(repo_root(&home.join("notes"), Some(&home)), None);
        std::fs::remove_dir_all(&base)?;
        Ok(())
    }

    #[test]
    fn own_process_is_readable() {
        let me = process_facts(std::process::id());
        assert!(me.exe.is_some());
        assert!(me.cwd.is_some());
        let parents = parent_map();
        assert!(parents.contains_key(&std::process::id()));
    }
}
