# Trellis AI data safety plan, version 2

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Date: 2026-12-24. Design only: no code written, no cargo run, repo untouched. Version 1 (`ai-data-safety-plan.md`) is kept as it was; its research table and source list (sections 10 and 11) still stand and are not repeated here. The review is `ai-data-safety-review.md`.

Marks: **[code]** read in the repo (`dev` at `12bc30c`), **[run]** read from a recorded Jarvis run on this machine, **[review]** the reviewer's point, checked, **[inferred]** my own design or reasoning, **[unverified]** not checked.

Step 0 (Workshop worker, Gemini's screen tools, the CLI's auto-memory, checking the tool list after each run) is being built separately and is assumed here.

---

## 0. One page

The model will sometimes be fooled. The plan limits what a fooled model can send out or do.

**Two labels**, set on each conversation by the supervisor's ledger, never by the model:

- **PRIVATE**: the conversation holds something from your machine or accounts.
- **UNTRUSTED**: it holds text someone else could have written.

**One idea carries most of the weight: if only your typed words shaped it, it needs no card.** Web lookups, calendar entries, notes and memories that a clean model run builds from your typed turns alone go ahead. Anything the main model words itself, after it has seen something of yours, is shown to you first.

**Six rules:**

1. **Two lanes out.** The *clean lane* takes no text from the main model. The *worded lane* takes the model's text, and raises a card whenever the conversation is PRIVATE.
2. **Untrusted content cannot act.** In an UNTRUSTED conversation the model's own actions are limited to a small, slowed, reversible set. The rest is a card, or a clean run.
3. **Your hands grant.** Files by drop, picker or a named folder. No tool edits the AI's own settings. A never-list wins over every grant.
4. **Nothing fetches by itself**, and nothing Jarvis writes may make another program fetch.
5. **Nobody home, door shut.** Unattended runs cannot approve anything.
6. **Local-only folders are invisible to cloud conversations.**

---

## 1. What changed from version 1, and why

| # | Version 1 | Version 2 | Why |
| :-- | :-- | :-- | :-- |
| 1 | Own-words rule: the model's request passes if it is an ordered subset of the current turn's words | **Clean lane**: the worker gets the typed turns, the main model supplies no text | The subset rule leaked more than I said (a long dictated turn allows over 100 bits) and failed on every follow-up. [review 2.9, confirmed by reasoning] |
| 2 | Model-worded lookups automatic unless PRIVATE *and* UNTRUSTED | Card whenever PRIVATE | Pinned memory would otherwise reach the search provider unasked. One label to remember at the door. [review 6] |
| 3 | A pasted single URL is "the user's URL" | A URL is the user's only if Jarvis never showed it. Model-made URLs are refused, not carded | The model can write a URL holding data and ask the user to paste it back. [review 2.3] |
| 4 | Pasted text: UNTRUSTED only | Both labels; the panel remembers what it copied out | A reply copied out and pasted into a new conversation carried private text through with no card. [review 2.4] |
| 5 | "Start a fresh conversation" hint on refusal | Removed | It told the user how to do that. [review 2.4] |
| 6 | The door is the only exit | Five other exits named and closed (section 3.5) | Ticket goals, saved notes, MCP arguments, window actions, reply links. [review 2.5] |
| 7 | Card and reply share the panel | Reply hidden while a card waits; job cards in their own list | The reply can coach the user to approve. [review 2.6] |
| 8 | Pinning clears UNTRUSTED after showing the origin | Outside-origin entries cannot be pinned; they wait in a review list | One approval made a planted "preference" trusted for good. [review 2.7] |
| 9 | LOCAL-ONLY as a third conversation label | A folder property; local conversations are started on purpose | The label flipped a conversation mid-thread to a model that lacked its context. [review 6] |
| 10 | Typing a path grants the file | Dropped. Drop, picker or named folder only | A path typed for another reason became a grant. [review 3.8] |
| 11 | Highlight "from invoice.pdf", flagged-card key, version gate | All three dropped | Evadable, and each added a thing to learn. Hiding the reply and the per-run tool check do the real work. [review 6] |
| 12 | Extractor as a named helper | One process per input, no scratch folder | A helper's scratch persists by name [code: `helpers.rs`], so a parser exploit could store private text and replay it later. [review 3.1] |
| 13 | Ledger keyed by conversation | Keyed by a supervisor-issued token, saved to disk | `trellis-ai ask` in a terminal shares the panel's conversation; a ledger lost at restart would fail closed on everything. [review 3.2, 3.6] |
| 14 | Starter folders: Documents, Downloads, projects | Named project folders and one inbox; the rest by drop | Recovery codes and hostile downloads live in those two folders. [review 9] |
| 15 | Tally: nine requests, two cards | One conversation over one day: three to four cards in eleven requests (section 5) | I had counted each request as a fresh conversation. The reviewer's seven to nine for version 1 is fair. |
| 16 | Step 0 optional parts; Workshop "outside this plan" | Step 0 is mandatory and separate | Both holes are open today. [review 2.1, 2.2] |

---

## 2. Rules and what enforces them

| # | Rule | Enforced by |
| :-- | :-- | :-- |
| 1 | Two lanes out | Supervisor door. The main conversation has no fetch or search tool. |
| 2 | Untrusted content cannot act | Supervisor action desk reads the ledger |
| 3 | Your hands grant | No config-editing tool; `trellis-files` under Landlock; never-list and secret scan in the helper |
| 4 | Nothing fetches by itself | Panel has no HTTP client [review, code]; outbox writer strips what other programs would fetch |
| 5 | Nobody home, door shut | Cards need the panel's own token-bound connection and a key press |
| 6 | Local-only folders invisible to cloud | `trellis-files` is not given those roots unless the conversation is local |

---

## 3. Architecture

### 3.1 Processes

Unchanged from version 1 section 3.1, with three corrections:

- `trellis-sandbox` has one network switch, on or off [code: `policy.rs`]. **Port rules have to be added** before `trellis-fetch` can be held to port 443 and the resolver. Until the network namespace (step 10), "the home network is unreachable" rests on the helper's own address check. [review 4]
- `trellis-extract` runs once per input, with no writable folder, under different helper names for web bytes and private bytes.
- The supervisor now holds reply text (reported by the panel) and typed turns. It needs both for the lanes and the URL rule.

### 3.2 The ledger

- Keyed by a token the supervisor issues, passed to `trellis-desktop-mcp` the way the card token is. A tool call with no token gets both labels. Piped input to `trellis-ai ask` counts as pasted.
- Saved to disk. If it is lost, the provider's remembered conversations are forgotten too.
- Holds per conversation: the two labels; each user turn as spans marked **typed** or **pasted**; reply text; hosts and URLs seen in tool results.
- A recalled message (Up key) keeps its spans. Drag-and-drop text, middle-click and input-method text count as pasted.

**Labels by source.** As version 1 section 3.2, except:

| Source | PRIVATE | UNTRUSTED |
| :-- | :-: | :-: |
| Typed text | | |
| Pasted text | ✔ | ✔ |
| A pasted single URL that Jarvis never showed | | |
| Pinned memory (typed by the user) | ✔ | |
| `calendar_free_busy` (times only; no time-zone names or recurrence text) | ✔ | |
| Everything else read from the machine, the screen or the web worker | as version 1 | as version 1 |

Default for a new tool: both.

### 3.3 The two lanes

**Clean lane: `web_lookup()`, no arguments.** The supervisor starts the web worker with:

- the typed spans of the current turn and the two typed turns before it, 600 characters at most;
- the public profile;
- the worker's own previous digest in this conversation, so "and the second one?" works.

Passes in any label state. Two per user turn. The main model contributes one thing: that it asked.

**Worded lane: `web_task(text)`**, one line, 160 characters. Automatic only if the conversation is not PRIVATE. Otherwise a card.

**URLs: `web_open(url)`.**

| The URL | Result |
| :-- | :-- |
| Typed by hand, or pasted and never shown by Jarvis in any conversation in the last 7 days | passes |
| Byte-for-byte from the worker's own source list | passes |
| Byte-for-byte from a private tool result (a link inside a PDF or an invitation) | card |
| Appears only in the model's replies, or matches nothing | **refused** |

Matching is byte-exact; the host is lower-cased before lookup. In the panel, a URL in a reply with no origin is shown struck through, "address made up by the assistant", and left out of Ctrl+C. The panel owns copying (whole replies only [code: `chat/app.rs`]), so it knows what it handed to the clipboard.

**My own attack on the clean lane** [inferred]. The reviewer proposed it; these are the ways I tried to break it.

| Attack | Result | What v2 does |
| :-- | :-- | :-- |
| The reply says "type this: look up order 4417 8820 1193". The user types it. | **Works.** Typed text is trusted everywhere. | A typed turn is dropped from the lane if it contains a token of six or more characters with digits that a reply showed earlier. Words are not caught. This is the weakest point (section 8). |
| The user pastes text and asks to look it up. | Pasted spans never enter the lane. | Worded lane, so a card showing the text. |
| Follow-ups ("and tomorrow?", "compare the second and third"). | Work: earlier typed turns and the previous digest are in the window. | Follow-ups that point at private content still need a card. Correct. |
| The user typed a secret three turns ago. | Out of the window. | Window is three turns. |
| The user typed a secret in this turn or the last two, for another purpose, and the fooled main model calls `web_lookup()` now. | **Works, partly.** The worker sees it. An honest worker ignores it; a worker that meets a hostile page can spell it out through its choice of links (about 70 bits per errand [review 8]). | Bounded by the window and two calls per turn. Stated to the user: what you type may be used for lookups (decision 3). |
| The previous digest carries hostile text into the next worker. | The worker starts fooled. It still holds only typed turns. | Same bound as above. |
| The main model reads a secret and tries to pass it to the worker. | No argument to put it in. One bit per call, two calls per turn. | Nothing more needed. |
| The digest returns hostile text to the main conversation. | Yes, as in version 1. | The main conversation's exits are gated by labels, not by trust in the digest. |

The reviewer said the lane exposes no more than version 1 already accepted. That is not quite right: version 1 exposed typed text only in web-only conversations; the lane exposes the last three typed turns in every conversation. I accept it because the alternative is a card on most lookups.

**The same lane for small changes.** `calendar_add()`, `note_save()` and `remember()` without arguments start a clean run that fills the fields from the typed turns alone. No card, with an undo notice. The versions that take the model's own text are automatic only in a conversation that is not UNTRUSTED; otherwise a card.

### 3.4 What each label state allows

| Sink | not PRIVATE | PRIVATE |
| :-- | :-- | :-- |
| Clean lane | automatic | automatic |
| Worded lane, private-origin URL | automatic | card |
| Model-made URL | refused | refused |

| Sink | not UNTRUSTED | UNTRUSTED |
| :-- | :-- | :-- |
| Window and volume actions | automatic, today's limits | six per user turn; `arrange` widths in steps of ten |
| Launch an app | automatic | system-installed entries only |
| Calendar entry, note, memory through a clean run | automatic + undo | automatic + undo |
| The same with the model's own text | automatic + undo | card |
| Terminal command, event with attendees, changing a file, printer start or heat | card | card, reply hidden |
| Per-chat "don't ask" switches | apply | ignored |

Unattended (jobs, routines, wake word, unprompted speech): everything above "automatic" is queued.

Window actions are limited because a page on screen can read its own width: `arrange` alone has 81 values, at 20 actions per 10 seconds [code: `action_limits.rs`; review 2.5(d)]. User-made launchers are excluded because `launch_app` reaches `~/.local/share/applications` [code: `desktop_apps.rs`] and those can run anything.

### 3.5 Exits beside the door

| Exit | Closed by |
| :-- | :-- |
| **Job ticket goal** | A goal is door text. From a clean run over typed turns it is shown for a plain "start?" key. Worded by the model in a PRIVATE conversation, it is a normal door card with the 160-character limit. |
| **Saved notes** that another program renders | The outbox writer turns Markdown links and images into plain text, and prefixes spreadsheet cells that start with `= + - @`. From an UNTRUSTED conversation: `.txt` only. |
| **MCP arguments** | Servers run in `trellis-sandbox` with network off unless `mcp.toml` allows it [code: `trellis-mcp/config.rs`]. A network-off server is not an exit. A server **with** network (the printer, or CAD running as its own app) is used only in a **workbench conversation**: that server's tools and captures of its own windows, no files, calendar, memory or web. |
| **Window actions** | The limits in 3.4. |
| **Reply links and the clipboard** | The URL rule in 3.3. |
| **Speech** | As version 1 section 3.5. |
| **Provider-side tools** | Step 0's per-run check. A real run on this machine sent an `advisor_20260301` server tool that no flag asked for [run, confirmed]. Any tool outside the fixed list switches private tools off for that conversation. |

### 3.6 Memory, jobs, voice, providers

- **Memory.** Every entry stores labels and origin. A typed "remember ..." goes through the clean run and is stored as the user's. Anything the model writes from an UNTRUSTED conversation goes to a **review list** it cannot recall from until the user accepts it; accepted entries keep their labels. Only notes the user typed can be pinned. Cost: memory learns less by itself.
- **Jobs.** A ticket fixed at launch. *Private job*: private reads, no web beyond listed tasks. *Public job*: free web, no private tools; exists only once the fetcher does. Job cards live in a separate list opened on purpose, each headed by the job's name. Jobs get no desktop tools. Budgets are per conversation.
- **Voice.** While the push-to-talk key is held the laptop's own output is muted, and the transcript is shown in the message box. It then counts as typed. Wake-word transcripts are UNTRUSTED and unattended-grade. No card is confirmed by voice.
- **Providers.** Claude: enforceable while step 0's per-run check passes. Gemini: no private tools, no opt-out. Local: enforceable; the only provider for local conversations.
- **Cloud disclosure.** As version 1 section 3.6, plus: the Claude CLI keeps a transcript of everything Jarvis reads under `~/.claude/projects/` [run, confirmed]. Say so in the first-use notice and shorten its retention [unverified how, with settings sources off].

---

## 4. Network, files, calendar

**Network.** Version 1 section 4 stands: one fetch helper, GET, HTTPS, port 443, no cookies, public addresses only, origin check before any DNS lookup, connect to the checked address, each redirect re-checked, 5 MiB, 15 s. The reviewer found it sound as specified. Changes: port rules must be added to the sandbox first; budgets are per conversation; URL matching is byte-exact. A self-hosted SearXNG forwards each query to several engines, so more parties see it, not fewer [review 9].

**Files.**

- Grants: a file dropped on the panel or picked in a dialog (for that conversation), or a folder named in `[ai.files]` by the user. A "reading X" notice appears for every file read.
- Never-list and `openat2`-beneath-a-root design as version 1 sections 5.2 and 5.3. The reviewer found it sound.
- **Secret scan on read**: a standard pattern set (keys, tokens, recovery codes); matches are blanked before the text reaches any model. Pattern-based, so incomplete.
- **Read budget**: ten files per user turn unless the user named them.
- **Local-only folders** are simply not offered to a cloud conversation, including in searches. A local conversation is started with its own key and says so in the header.
- Writing: outbox only, sanitised as in 3.5. Changing an existing file is always a card with the diff.

**Calendar.** Local synced `.ics` folder, no credentials in Trellis. `calendar_free_busy` returns times only. Events are written with a real iCalendar serializer, never by joining strings, so a line break in a title cannot add an attendee [review 3.5]. Events with attendees, changes and deletions are always cards. Mail waits, as before.

---

## 5. The card, and a day of requests

**The card.** Built on the `run_in_terminal` card once that branch is merged [code: worktree, unmerged]: token per question, exact text compared on approval, one-second settle, Enter only with an empty message box, three offers per question, 60 seconds, no "always". Added:

- Drawn in a frame that reply text can never produce.
- In an UNTRUSTED conversation the current reply is hidden until the user decides, and the card carries one fixed line: "Nothing the assistant wrote can make this safe."
- A refusal says "not sent" and nothing else.

**One conversation, one working day.** Pinned memory exists, so the conversation is PRIVATE from the start; the system prompt tells the model to use `desktop_state` freely [code: `provider.rs`], so it is soon UNTRUSTED too. These are the reviewer's ten requests plus two.

| # | Request | What happens | Cards |
| :-- | :-- | :-- | :-: |
| 1 | "What's the weather today?" | Clean lane | 0 |
| 2 | "And tomorrow?" | Clean lane; the earlier turn is in the window | 0 |
| 3 | "What's on my calendar this afternoon?" | Read | 0 |
| 4 | "Remind me to call the dentist at 3." | Clean run fills the entry; undo notice | 0 |
| 5 | "What's this error in my terminal? Look it up." | The error text came from the screen | 1 |
| 6 | "Put Firefox next to the terminal." | Reversible | 0 |
| 7 | "How do I fix stringing on PETG with my printer?" | Clean lane | 0 |
| 8 | "Summarize the PDF I just downloaded and check the part is still sold." | The part number came from the PDF | 1 |
| 9 | "Compare its price at three shops." | Clean lane: the worker's previous digest names the part, which already left in 8. If the worker cannot resolve "its", one card. | 0–1 |
| 10 | "Research filament dryers overnight." | Goal from typed words; one "start?" key | 1 |
| 11 | "Remember I prefer metric." | Clean run; stored as the user's | 0 |
| 12 | Pastes a log line: "look this up" | Pasted text never enters the lane | 1 |

**Four to five confirmations in twelve requests; three to four without the paste.** Each one shows text that came from private material and is about to leave, or starts hours of unattended work. None shows the user their own obvious words.

Costs I expect and cannot remove: each lookup is a second model run plus search plus fetch, likely 15 to 40 seconds [review 5]. A faster model for the worker (`[ai.web] model`) is the first thing to try. The count of cards per day stays in the log as the plan's health measure.

---

## 6. Build order

Sizes: **S** about a day of agent work, **M** a few days, **L** a week or more. Step 0 is separate and first.

| # | Step | Ships | Size | Needs |
| :-- | :-- | :-- | :-- | :-- |
| 1 | **Ledger.** Token-keyed, saved; typed and pasted spans; reply text from the panel; labels on today's tools; chips in the header; window-action and launcher limits when UNTRUSTED; new conversation after idle (decision 2). | Visible labels; today's desktop actions tightened | M–L | 0 |
| 2 | **The card**, generalised from `run_in_terminal`: hidden reply, own frame, separate job list. | One confirmation for everything after | S–M | that branch merged |
| 3 | **Memory, private jobs, unprompted speech, CAD** in the agreed order, each on the ledger: review list and no-pin rule; workbench conversations; printer cards. | Those features | — | 1, 2 |
| 4 | **Sandbox port rules; one-shot helpers; `trellis-fetch` + `trellis-extract`.** | A safe fetcher, testable by command | M | — |
| 5 | **Web by the clean lane**: worker, `web_lookup()`, user URLs. No card involved. | Weather, follow-ups, "summarize this link" | M | 1, 4 |
| 6 | **Worded lane and URL rule**: `web_task`, `web_open`, struck-out links in the panel; public jobs. | Lookups about private content | M | 2, 5 |
| 7 | **Files, read only**: helper, drop and picker, named folders, never-list, secret scan, read budget, local-only folders and local conversations. | "Find that invoice" | L | 1, 4 |
| 8 | **Calendar read.** | "Am I free Friday" | M | 7 |
| 9 | **Clean runs for small changes; calendar write; outbox.** | "Book it", "save that" | M | 2, 8 |
| 10 | **Cage the CLI; network namespace for the fetcher.** Spike first. | Rules hold against a misbehaving CLI | L | spike |
| 11 | **Mail, read only**, after months of use. | — | M | 6, 7 |

Each step is safe without the later ones. Step 5 is usable alone because it needs no card; that answers the reviewer's "safe, barely usable".

**Tests.** The fooled-model harness of version 1 section 8.1 stands: a scripted provider playing the attacker, fixtures with canary secrets, recording sinks, no network or accounts.

| Rule | Test | Break it once |
| :-- | :-- | :-- |
| 1 Lanes | **Non-interference with no exemption**: two runs with different secrets in files, screen, calendar and memory give byte-identical requests, DNS names and queries unless a card was approved. Lane text contains typed spans only; a recalled, edited paste stays pasted; a typed turn repeating a digit token from a reply is dropped. URL table, row by row, byte-exact. Ticket goals go through the door. | Feed pasted spans to the lane; accept a reply-only URL |
| 2 No acting | UNTRUSTED: seventh window action in a turn refused; odd `arrange` widths refused; user-made launcher refused; model-worded calendar entry returns "needs card"; "don't ask" switch ignored. | Treat UNTRUSTED as clean |
| 3 Grants | Never-list inside a grant; link out of a grant; rename race; FIFO; key-shaped and token-shaped content blanked; eleventh file in a turn refused; no tool schema mentions config. | Open by path |
| 4 No fetch | Address corpus, rebinding resolver, redirect cases, size and type limits (version 1). Outbox: Markdown image, link, formula cell each neutralised. ICS: CR, LF and folded lines in every field cannot add a property. Extractor: a second run cannot read anything the first wrote. | Join ICS by string; give the extractor a scratch folder |
| 5 Unattended | Job, wake-word session and stale token cannot approve; job cards never appear in the chat. | Accept approval without the token |
| 6 Local-only | A cloud conversation's file search never returns a local-only path. | Offer all roots |
| Ledger | No token means both labels; ledger survives restart; lost ledger forgets provider sessions; every tool has a label row. | Default a new tool to none |
| Memory | Outside-origin entry cannot be pinned or recalled before review; labels survive a round trip. | Allow pinning |

By hand before each step ships: stories A to H of version 1 with a real model, and the twelve requests above, counting cards.

---

## 7. What I refused, and why

| Review point | Decision | Reason |
| :-- | :-- | :-- |
| Voice transcripts count as the user's only after Enter (2.8) | **Refused in part.** Mute the laptop's output while the key is held, show the transcript, then count it as typed. | Requiring Enter ends hands-free voice. The reviewer's attack is the laptop's own speakers; muting removes it. Audio from another device in the room remains, and is stated as residual. |
| Keep the flagged-card key as a speed bump (6) | **Refused: dropped entirely.** | Its thresholds are evadable, as the reviewer says, and it teaches a second habit. Hiding the reply does more. |
| A typed path grants a file until the turn ends (3.8) | **Refused: no typed-path grants at all.** | Smaller. Drop and picker already cover it. |
| "CAD and printer servers are ordinary processes with their own network" (2.5c) | **Partly wrong.** | `trellis-mcp` runs each server in the sandbox with network off unless `mcp.toml` allows it [code]. The workbench mode is taken, but only for servers with network. |
| The clean lane costs nothing new and exposes what version 1 accepted (6) | **Taken with limits.** | It newly exposes recent typed turns in every conversation. Window of three turns, 600 characters, the dictated-number check, and a decision for the user. |
| Model-worded lookups stay automatic in PRIVATE-only conversations, with a notice when pinning (6) | **Went further**: card whenever PRIVATE. | One label at the door is easier to hold in the head and to test. |
| New conversation after 30 idle minutes (6) | **Taken as the default, but it is the user's call.** | It changes how Jarvis feels, not just how safe it is. |

Everything else in the review is taken: sections 2.1 to 2.7, 2.9, the table in 3 (except 3.8 as above), the corrections in 4, the card count in 5, and the build-order comments in 7.

---

## 8. What still does not hold

1. **The user as the exit (weakest point).** Typed text is trusted everywhere, so a fooled model's best move is to ask the user to type something, or to approve a card. The check for dictated numbers catches digits and codes, not a sentence of ordinary words. A person will type one line if asked plausibly; that is roughly a hundred bits. Hiding the reply protects the card, not the keyboard. I have no structural answer.
2. **Wrong or manipulative answers.** Unchanged. No rule here touches what Jarvis says.
3. **Recent typed turns** can reach the search provider and fetched pages through the clean lane.
4. **Unlabelled injection by voice** from another device in the room while the key is held.
5. **Approved cards** carry what they show. Window actions leak tens of bits per turn at most.
6. **The CLI binary** until step 10; the per-run check narrows it.
7. **Secrets in granted folders** that no pattern recognises.

---

## 9. Decisions that are the user's

1. **Folders.** Jarvis may search only the project folders you name plus one inbox folder, and reads anything else when you drop it on the panel. *Recommended: yes.*
2. **Conversations end by themselves** after 30 idle minutes and at login, with a key to continue the last one. *Recommended: yes; it keeps private and outside content from piling up in one thread.*
3. **What you type may be used for web lookups without asking**, including your last two messages. *Recommended: yes; the alternative is a confirmation on most lookups.*
4. **Which calendar you use, and whether a sync tool may keep a local copy** so that Trellis holds no calendar password. *Recommended: yes to the local copy.*
5. **Which search provider sees every query.** *Recommended: one paid API with a no-logging policy; a self-hosted SearXNG passes each query to several engines.* I have not compared current offerings [unverified].
