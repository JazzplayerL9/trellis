# Plan: scenes ("set me up for ...")

State: steps 1 and 2 built and used since 2026-12-30 (`docs/CONFIGURATION.md`, Scenes); projects see the end. The name is open (scene, activity, workspace set).

## What it is
One sentence, a click or a shortcut sets the desktop up for a kind of work: 3D design, programming, gaming. Workspaces get their
layouts, the programs open on the workspaces they belong to, terminals start in the right folders. Then the AI asks what to
work on: something that exists (found from a rough description) or something new, made ready in the right place. It stays as the
assistant for that work, with the tools that belong to it (for 3D design the CAD tools, for programming the project).

## How
1. **A scene is a plain file**, not something the AI makes up each time: tags with layout, programs with tag and folder, terminals
   with folder and first command, settings while it is on (stay awake, notifications off, night light off, performance), folders to
   search for existing work, a template for new work, the AI's tools and a few words of instruction.
2. **Works without the AI**: launcher, start menu, shortcut, `trellis-scene start NAME`. The AI is one more way to start it.
3. **Made by showing, not by writing**: arrange the windows once, then "save this as my 3D printing workspace". The AI can write or
   change one as well; the user sees what it will start before it is saved.
4. **Starting is safe to repeat**: what runs already is moved to its place, not opened twice. Nothing is closed without asking.
   Switching puts the other scene's windows out of view, not away. One undo brings the state before back.
5. **Finding work**: names, folders, dates and notes in the scene's folders, best few shown with a preview; the user picks. Only
   folders the scene names, all of them trusted ones.
6. **Asks one question**, not five: "Something new, or one you have?" Silence is fine: the desktop is ready anyway.

## Permissions
A scene starts programs and commands. The user approves the whole list when it is saved; starting it later needs no card. A change by
the AI needs approval again. The AI can start a scene, never edit it silently. Independent security review before it ships.

## What is there already
Layouts per tag and set at once, window rules (tag by program), startup programs, terminals that survive a reload, trusted folders,
CAD tools for the AI, voice, stay-awake, restoring programs after a reload.

## What is missing, in order
1. Start a program on a given tag, also when its window comes late or from another process (rules match by program only).
2. The scene file, `trellis-scene start`, "save what is open now".
3. A request for the AI: list, start, propose a change. Then the question and the search for existing work.
4. New work from a template (folder, first file, git).
5. Settings while a scene is on, put back when it ends. Gaming: fullscreen, notifications off, stay awake, power profile.

## Look at first (Rule #0)
KDE Activities (separate worlds, but few use them: too much to set up by hand; avoid that), Awesome and Hyprland rules and
startup on a tag, i3/sway `append_layout` (placeholders waiting for a window), tmuxinator (a project as a file), GNOME and KDE session restore.

## Scenes for projects (2026-12-31)

- A scene file may have `project = "~/Projects/x"` and, per workspace, `open = [{ path | page, with }]`. It
  stays with the user's settings and is never read from the project, so a project from somebody else
  cannot start anything.
- Saving for a project (`scenes/save.rs`): files come from the arguments a program was started with, only if
  they exist and lie in the project. Files opened from a program's own menu cannot be seen from outside.
  Command lines are never saved: they may hold a password.
- The chat does not open by itself, because it would take the keyboard while the programs load. The project
  of the scene is noted instead (`trellis_proto::current_project`), only for scenes the user started, and
  `/workshop` without a folder uses it.
- `Super+N`: Enter keeps the note in `TRELLIS-NOTES.md` in the project (left out of git), Ctrl+Enter gives it
  to the worker.
- Open: files of a scene the AI starts (security review first); adding a file to a scene by a command or in
  a window instead of in the file.
