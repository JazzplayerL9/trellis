# Safe sleep: get ready first, then sleep

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Date: 2026-12-29. Idea by the user: a list of things to put into a safe state before sleeping, instead of repairs after waking.
Reason: the fingerprint reader was refused after waking (fprintd 1.94.5 cannot close a reader while suspended).

## How others do it (source read 2026-12-29)
| | Before sleep | After waking |
|---|---|---|
| **KDE** kscreenlocker c1c09c5 (`ksldapp.cpp`) | locks the screen, holding logind's delay | nothing, says so in a comment |
| **GNOME** gnome-shell 08c354c (`screenShield.js`, `_prepareForSleep`) | cancels the running sign-in, fingerprint included, then locks | lights the screen; signing in starts anew |
| **hyprlock** b9567ea (`Fingerprint.cpp`) | stops the check but **keeps the reader claimed**; starts none while `PreparingForSleep` is true | starts the check when `PrepareForSleep(false)` arrives |
| **Trellis now** | locks, holding logind's delay | the lock screen starts its check afresh 2 s after waking |

## The catch
logind tells everybody at the same moment (`PrepareForSleep`). fprintd suspends its reader then, before a lock screen can let go
of it. So "before" needs one of two things: be the one who starts the sleep, or do nothing that fails while asleep.

## Design
1. **Trellis starts the sleep itself** wherever it can: power menu, idle time, and the lid (it takes logind's
   `handle-lid-switch` inhibitor while it runs; if Trellis is gone, logind's own setting applies again).
2. **One ordered list**, in the supervisor next to `SleepLockMachine`. Each entry: a name, `prepare`, `resume`, its own time limit.
   All of it together stays below logind's limit (5 s). An entry that fails or is late is logged and skipped: the lid must always work.
   The screen lock is the exception: it keeps today's rule.
   | Order | Prepare | Resume (in reverse) |
   |---|---|---|
   | 1 | lock the screen, wait until it is drawn | - |
   | 2 | stop the fingerprint check, release the reader, start none | check again once the reader is back |
   | 3 | stop listening and speaking, close the microphone | nothing starts by itself |
   | 4 | end or pause AI requests under way, keep the chat | say that the answer was cut off |
   | 5 | stop widgets, timers, reads of battery and network | read everything anew at once |
   | 6 | only then ask logind to sleep | - |
3. **Sleep that others start** (`systemctl suspend`, another program): the same list on `PrepareForSleep(true)`, but the reader stays
   claimed, as in hyprlock. This needs an own D-Bus client in `trellis-lock` instead of `fprintd-verify`, which always releases it.
4. Hardware that needs help (a USB reset of a reader) stays outside Trellis, as a system service; a hook folder is not planned.

5. **Faster after waking:** measured 2026-12-29: the reader is claimed 2.6 s after the lid opens, 2 s of it a fixed pause that waits for
   the USB reset. Wait for the end of that service, or for `fprintd` to answer, instead of a fixed time. Goal: under 1 s.

## Tests
A pretend logind and a pretend fprintd on a private bus that refuses to close while suspended, as the real one does. Every combination
of: locked or not, a check running or not, lid / menu / idle / foreign command, sleep / hibernate, mains / battery. An entry that hangs.
Then on a real laptop with a person present. The lock screen and the lid need a security review: the screen must be locked before sleep.
