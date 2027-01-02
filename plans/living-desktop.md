# The goal: a living desktop

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Written 2026-12-29. A fantastic base that never breaks, and on top of it a desktop that its user and the AI change without end: add
features, switch them off, bring them back, while the AI gets to know each person who logs in and becomes more useful day by day.

## Two layers
| | Base | Living part |
|---|---|---|
| What | compositor, lock, supervisor, permissions, sleep, recovery | settings, layouts, bar items, widgets, menus, hotkeys, routines, looks |
| Changed by | updates, tested and signed | the user, or the AI with their consent |
| Form | Rust | settings files and scripts in a sandbox (Rhai), each with a manifest: what it may see and do |
| If it fails | goes back to the last version that worked | only that piece stops; the desktop goes on without it |
The AI never rewrites the running base. A feature that needs that becomes a proposal: a change to the source, tested, reviewed, installed as an update.

## Restore, always
- Before each change: a restore point (settings, scripts, what is switched on). Undo one change, or go back to a day.
- A change that touches the picture or input is on trial: it goes back by itself unless confirmed.
- After a crash or a start that fails, the newest change is switched off first, and the desktop says which one it was.
- Restoring works without the AI, without network and without a working picture: by key, from the login screen, from a text console.
- Each feature can be switched off without being deleted. Nothing is deleted by the AI.

## Knowing its operator
- Per login: own memory, own settings, own permissions; nobody else's are readable.
- Learns from what it is told and, only if allowed, from how the desktop is used (which programs together, when, which settings are changed back).
  Watching is off until switched on, visible while on, stays on the computer, and stops in Privacy Blackout.
- Everything it believes can be read, corrected and deleted on one page. Guesses are marked as guesses.
- It suggests at calm moments, once; "no" is remembered. It never gives itself more rights because of what it learned.

## Accounts (low priority)
As in KDE: sign in once, programs and widgets use it. Calendar first (a synced local copy, CalDAV where it exists), then mail and contacts.
Google Calendar; Proton where Proton offers a way in (to be checked: Mail Bridge; calendar). Keys in the system's password store, rights per account.

## Steps
1. The AI configures Trellis, with undo, reset and history (exists as a design: `notes/ai-actions.md`).
2. Restore points over everything, and recovery by key.
3. Features as pieces with a switch: layouts, bar items, menus (`plans/best-of.md`, rows 1 to 3).
4. The AI writes such pieces, with a preview and a trial.
5. The page "What I know about you"; then suggestions from use.
6. Accounts.
Steps 1, 2, 4 and 5 each need a security review before they ship.
