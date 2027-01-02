# Trellis Desktop: tracker and hand-off

Everything needed to continue Trellis from any computer, with any AI model or none. Updated 2027-01-01.
This branch (`handoff`) holds the tracker, builders' notes, plans and release scripts. Finished code is in
[`dev`](https://github.com/JazzplayerL9/trellis/tree/dev), stable code in `main`, unfinished code in the `wip/*` branches ([CODE.md](CODE.md)).

## Start here
1. `git clone https://github.com/JazzplayerL9/trellis && cd trellis && git checkout dev`
2. Read `AGENTS.md` (binding rules), `README.md` (build and install), `STATUS.md` (what works, what's unconfirmed), `docs/ROADMAP.md`.
3. Pick the first open line of [PUNCHLIST.md](PUNCHLIST.md), read its plan or note in [notes/](notes), and `git checkout wip/NAME`. A `wip` branch is one snapshot on top of `dev`, saved as it was: it may not compile. Bring it up to date with `dev` first.
4. Before anything goes to `dev`: `./scripts/verify.sh` passes. `main` only with the owner's OK. Never force-push.
5. Nothing here needs a particular AI. Trellis' own assistant works with several providers, see `docs/CONFIGURATION.md`.

## Goal
A complete, configurable Linux desktop that tiles windows by default, with an assistant built in that can set it up for you (agreed 2026-12-26). What is open, and in which order: [PUNCHLIST.md](PUNCHLIST.md).

A desktop with a capable assistant at its centre: it sees what it's allowed to see, speaks and listens, builds small tools, helps in the workshop, and asks before anything that matters. Beside it, everything a daily desktop needs.

## To-do
One list: **[PUNCHLIST.md](PUNCHLIST.md)**. Designs and reasons: [plans/](plans). What is done: `docs/ROADMAP.md` in `dev`.

## Decisions that hold
- **Desktop:** follow desktop standards; usable whole, in pieces or one at a time; easy by default, measured in steps; no distracting pop-ups or stolen focus; everything can be undone or set back to its default; providers are swappable.
- **AI permissions:** opening documents: asked once. Office files, other folders and programs with options: a card each time; macros never. Ending a program: a card each time, yes by click or key, never by voice. Terminal commands: a card with the exact command and folder, every time. Typed text may be used for a web search; what was read from the screen or files may not. Remembering something said aloud: reviewed and confirmed. The AI never changes its own permissions, the provider list, memory rules, the lock or Privacy Blackout, and never deletes tools the user kept.
- **Workshop:** designing is free; opening, overwriting and exporting ask. Printers: looking is free; upload, print, heat, move and settings each need a card. Temperature limits are set per printer by the owner. Tests use stand-ins, never a real printer.
- **Reviews:** each AI feature that touches permissions gets an independent security review before it ships.
- **Web search:** Claude's built-in search first; DuckDuckGo doesn't allow programs.
- **Pieces:** git tags before crates.io; `trellis-*` names stay; the shared crate stays; "pin the version", no promise of support.

## Release
Scripts in [scripts/](scripts) show the routine (paths are from one computer, adjust them): `bundle.sh` checks, pushes `dev` and builds the package from [packaging/](packaging); `install-bundle.sh` installs, reloads, and goes back by itself if the desktop doesn't answer. Tests never touch the running desktop.

## Rules for this tracker
- A new wish, decision, merge or finished piece changes PUNCHLIST.md in the same sitting. Finished lines go; git keeps the history.
- Each builder keeps a note: goal, commits, what's proved, what isn't, next step.
- This is public: plans and reasoning belong here. Personal files, quotes and opinions do not, nor addresses, keys, home paths or places.
