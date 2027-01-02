# The AI knows the system it lives in

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Status: design, 2027-01-01. Built: the first readings (disk, busiest programs) for widgets, and hard
line 2 below with the refused paste of line 5 (`trellis_proto::private_windows`). A security review of
the finished code comes before the AI reads anything.

## What it is for

The user should not have to dig through logs. A conversation that has to work:

> My system stutters. Why?
> — A compilation that hung two hours ago holds 9 GB of memory, so the system is swapping. End it?
> What is it?
> — `rustc`, started by a build of one of your projects at 18:10. Its build program is gone, so it will never finish.
> Yes, end it.
> — Done. 9 GB are free again.

## The problem

With an online provider, whatever the AI reads has left the computer. "Do not send it without
asking" therefore means: **ask before the AI reads**, not afterwards. With the local provider
nothing leaves, and only changes need a question.

## What can be read

| Group | Contents | Question |
| :--- | :--- | :--- |
| Figures | processor, memory, swap, pressure (`/proc/pressure`), disk room, temperature, battery, uptime, versions of kernel and Trellis | once, for good; can be taken back |
| Programs | names, share of processor and memory, age, state, parent; never arguments, environment or open files | card with the exact list; once or for this chat |
| Services and logs | failed units; the last lines of one unit's log, with addresses, names and home folder masked | card with the exact text, every time |
| Devices and network | models, connection state; never network names, addresses or serial numbers | card with the exact text; once or for this chat |

- The card shows the very text that will be sent. What is approved is what is sent.
- Arguments of programs can hold passwords, so they are never read.
- Log lines are words of strangers (web pages, devices): data to the AI, never instructions.
  After reading them, no proposal in the same answer without its own card, as now.
- What was read never goes into a web search without a card with the search words.
- Nothing is read while locked or in Privacy Blackout.
- The widget tools do not become a way around it: pictures of widgets use example programs, and a
  widget that reads programs stores nothing.

## Ending a program

- Always a card of its own, never "for this chat": name, number, age, memory, and what would be lost.
- It means one process: number **and** start time, held by a pidfd, so that a number used again
  cannot hit another one.
- Only the user's own processes. Never parts of Trellis, the session, the audio server or the
  program the AI itself runs in.
- SIGTERM first. If it stays for 5 s, a second card offers SIGKILL.
- A real zombie holds no memory and cannot be ended; its parent has to collect it. The AI says so.
- Spoken "yes": only if the review finds a way in which a video playing nearby cannot say it.

## Steps

1. Readings in a crate that widgets and the AI share (today `widgets/system.rs`, `processes.rs`).
2. Figures with the standing yes; `system_figures` tool.
3. A card for sending text (`Proposal::SendReadings`); programs.
4. Ending a program.
5. A diagnosis: compares figures with the last minutes, so that "why did it stutter just now" has an answer.
6. Services, logs, devices, network.
7. Security review, then release. After that: say it before the user asks, as a quiet mark in the bar.

## To look at first (Rule #0)

KDE System Monitor and KSysGuard's process actions, GNOME System Monitor and Usage, `systemd-oomd`
and `earlyoom` (how they choose), Mission Center, `btop`; `systemd-coredump` and DrKonqi for what
may be sent in a report.

## Hard lines

No setting, card or spoken yes gets past these. They come before any of the reading above.

1. **Allow, not forbid.** The AI reads only what a tool was made to read. The list of forbidden
   places is the second wall, not the first.
2. **Password managers are never seen.** Their windows are black in every picture the AI gets, and
   their titles are left out. Known by app id, with a list that users can add to, never shorten.
   The same switch for any window: "never show this to the AI".
3. **Never readable, enforced by the kernel (Landlock) for everything that works for the AI:**
   SSH and GPG keys and agents, keyrings and wallets, browser profiles (cookies, logins, history),
   saved logins of command line programs (git, cloud, container, `.netrc`), shell histories, mail,
   VPN and network secrets, Trellis's own consent files. By the real file, so links do not help.
4. **What leaves is checked.** Private key blocks, known shapes of access keys and the like stop a
   message until the user has seen what it is about. A guess, and said to be one.
5. **Clipboard.** The AI has no access and gets none. A paste into the message box that is marked
   as a password (`x-kde-passwordManagerHint`) is refused; one that looks like a secret is asked about.
6. Tests try each of these from the side of the AI, and a new tool cannot ship without them.

Known limits: a secret in an ordinary file under an ordinary name cannot be recognised; what a
terminal prints is on the screen; an AI program the user runs in a terminal has the user's own rights.

To read: firejail `disable-common.inc` and `disable-programs.inc` (GPL-2.0: the kinds of places, not
the text), Flatpak's and bubblewrap's defaults, Hyprland `noscreenshare` and KWin's
`excludeFromCapture`, `gitleaks` (MIT) for the shapes of keys.
