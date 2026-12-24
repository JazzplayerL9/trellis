//! What every headless Claude Code run of Trellis has in common.
//!
//! Two parts of Trellis run the `claude` program: `trellis-ai` (the desktop's brain) and
//! `trellis-workshop` (fixes in the background). Both need the same things kept out, so the
//! environment that keeps them out lives here, once.
//!
//! # Research (2026-12-24, Claude Code 2.1.357)
//! `code.claude.com/docs/en/env-vars` and `…/memory`, checked by running the installed CLI
//! against a scripted API in a network namespace, with a throwaway home that held marked files:
//! * **Auto memory** loaded in Trellis's runs: `MEMORY.md` from
//!   `~/.claude/projects/<folder>/memory/` was in the request, whatever `--setting-sources` said.
//!   Anything running as the user can write that file, and it would steer every conversation.
//! * **`CLAUDE.md`** did not load with `--setting-sources ""`: neither `~/.claude/CLAUDE.md` nor
//!   one in a folder above the run's. The documentation doesn't promise that, so it is turned
//!   off by name as well.
//! * **The advisor** is a tool that runs on Anthropic's servers and gets the whole
//!   conversation. It was offered in real runs without Trellis asking for it.

/// Environment variables set for every run: no auto memory, no `CLAUDE.md` files, no advisor.
pub const ISOLATION_ENV: [(&str, &str); 3] = [
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", "1"),
];
