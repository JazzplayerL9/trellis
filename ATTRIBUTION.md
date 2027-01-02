# Third-Party Attribution & Provenance

Trellis Desktop is licensed under the **MIT License** (see [`LICENSE`](./LICENSE)).

In keeping with our **Research-First** and **Craft & Graft** principles, whenever Trellis
draws architectural patterns, UI conventions, or cleanly reimplemented feature mechanics
from upstream open-source projects, we record explicit provenance, upstream SPDX license
status, and credit here (and inside each individual Living App's `ATTRIBUTION.md`).

> **License Compatibility Policy:** Code or directly derived assets from copyleft projects
> (e.g., GPL/AGPL) must NEVER be copied into this MIT repository without explicit license
> compatibility review and maintainer approval. Clean-room reimplementations based on
> documented behavior or public protocols still receive transparent credit below.

---

## Architectural Inspirations & References (Phase 1)

| Project | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **`dwl`** (`codeberg.org/dwl/dwl`) | GPL-3.0-only *(conceptual inspiration only; zero code copied)* | Minimal 9-tag bitmask tiling model, master-stack (`nmaster`/`mfact`), monocle, SSD borders, and concise layout symbols (`[]=`, `[M]`, `><>`). |
| **Smithay** (`github.com/Smithay/smithay`) | MIT | Rust Wayland compositor library (`smithay 0.7`) used for `trellis-comp`'s Wayland protocol frontend (`xdg-shell`, `xdg-decoration`, `wlr-layer-shell`) and planned `smithay-egui` fallback overlay. |
| **Niri** (`github.com/YaLTeR/niri`) | GPL-3.0-or-later *(conceptual inspiration only; zero code copied)* | Unified headless virtual output pipeline shared between automated tests and off-screen verification, plus compositor-native screenshot concepts. |
| **COSMIC (`cosmic-comp`)** (`github.com/pop-os/cosmic-comp`) | GPL-3.0-only *(conceptual inspiration only; zero code copied)* | Lessons on keeping Smithay `Output` abstractions decoupled from physical DRM handles for virtual/headless outputs. |
| **Hyprland** (`github.com/hyprwm/Hyprland`) | BSD-3-Clause *(conceptual inspiration only; zero code copied)* | Automatic `HEADLESS-0` (`1920x1080@60Hz`) fallback output pattern and `wlr-screencopy` capture flow. |
| **KDE KWin & XFCE (`xfwl4`)** | GPL-2.0+ *(conceptual inspiration only; zero code copied)* | `xdg-decoration-unstable-v1` Server-Side Decoration negotiation (KWin) and clean-slate Rust/Smithay + `wlr-layer-shell-v1` exclusive-zone architecture (`xfwl4`). |
| **`egui` & `egui_mcp`** (`github.com/emilk/egui`, `rerun-io/egui_crates`) | MIT OR Apache-2.0 | Immediate-mode shell rendering (`egui 0.37`) and planned AccessKit-backed MCP UI introspection for `trellis-app-sdk`. |
| **CraftAnything** & **REA (`morluto/rea`)** | Reference workflows | Evidence-driven `MECHANICS.md` / `mechanics.json` separation of observed facts from estimates and automated verification rounds planned for `trellis-craft`. |

---

## Architectural Inspirations & References (Phase 2)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **UAPI.1 Automatic Boot Assessment & `systemd-boot` / `systemd-bless-boot`** (`uapi-group.org`, `systemd`) | LGPL-2.1-or-later / CC-BY-SA-4.0 *(public spec only; clean-room Rust implementation)* | Atomic `+tries-done` boot-entry filename counting, `LoaderBootCountPath` EFI handoff, and automatic fallback to Last-Known-Good (LKG) entries in `trellis-boot-guard`. |
| **GNU GRUB (`grub-reboot` / `grubenv`)** | GPL-3.0-or-later *(conceptual integration with CLI/spec only; zero code copied)* | One-shot `next_entry` candidate testing with automatic fallback to `saved_entry` (LKG) on kernel panic or hang. |
| **Linux `pstore` / `ramoops` & `systemd-pstore`** | GPL-2.0-only / LGPL-2.1-or-later *(kernel ABI/filesystem interface only)* | Bounded post-crash forensic extraction from `/sys/fs/pstore` and `/var/lib/pstore` following an unexpected fallback to LKG. |
| **GNOME (`gnome-shell`/`gsd-power`), KDE (`PowerDevil`/`kscreenlocker`), COSMIC (`cosmic-comp`/`cosmic-idle`), Hyprland (`hypridle`/`hyprlock`)** | GPL / LGPL / BSD-3-Clause *(public D-Bus & Wayland protocol patterns only; zero code copied)* | Zero-flash suspend-and-lock handshake combining `systemd-logind` `Inhibit("sleep", ..., "delay")`, `PrepareForSleep(bool)`, and `ext-session-lock-v1` modeled in `trellis-proto::power::SleepLockMachine`. |
| **hyprlock** (`src/auth/Fingerprint.cpp`, b9567ea) and **fprintd** 1.94.5 (`utils/verify.c`) | BSD-3-Clause / GPL-2.0-or-later *(behavior only; zero code copied)* | The lock screen says that the reader is ready when `VerifyStart` has succeeded, which `fprintd-verify` reports as "Verify started!"; until then it says that the reader is restarting (`trellis-lock::pam`). |
| **PipeWire** (`pipewire.org`) & **FreeDesktop `UPower` / `power-profiles-daemon`** | MIT / GPL-2.0+ *(public protocols & D-Bus specs)* | Reactive `AudioState` (sink/source volume, mute, capture-stream awareness for Privacy Blackout) and `PowerState` (battery, charging, lid, power profiles) State Graph contracts. |

---

## Architectural Inspirations & References (Live Session: XWayland, Popups, Reload Persistence)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Smithay `xwayland` / `X11Wm` + `anvil` reference compositor** (`github.com/Smithay/smithay`) | MIT | Rootless `Xwayland` spawning, `X11Wm` window management, and the `XwmHandler` callback structure in `crates/trellis-comp/src/xwayland_bridge.rs` follow Smithay's documented API and `anvil` example. |
| **`wl_pointer` protocol text** and **Smithay** (`AxisFrame` documentation, `anvil`) | MIT *(behavior reference only; no code copied)* | A touchpad scroll ends with `axis_stop` and wheel steps are passed on: `crates/trellis-comp/src/scroll.rs`. |
| **GNOME Shell** (`js/ui/swipeTracker.js`), **KWin** (`gestures.cpp`, `virtualdesktops.cpp`), **niri** (`src/input/mod.rs`), **Hyprland** (`UnifiedWorkspaceSwipeGesture.cpp`), read 2027-01-02 | GPL-2.0-or-later / GPL-2.0-or-later / GPL-3.0-or-later / BSD-3-Clause *(behavior reference only; no code copied)* | Three fingers sideways change the workspace once they lift, by way or by speed (GNOME's rule and its numbers), and the next workspace comes along with them as a live picture beside this one (Hyprland): `crates/trellis-comp/src/touch_gesture.rs`. |
| **Smithay `desktop::PopupManager`** | MIT | `xdg_popup` tracking and the popup placement rule (window position + popup offset − popup geometry origin) used when rendering and hit-testing menus. |
| **KDE `kwin_wayland_wrapper`** (`invent.kde.org/plasma/kwin`, MR 483) and **`wl-restart`** (`github.com/ferdi265/wl-restart`) | GPL-2.0-or-later / GPL-3.0-or-later *(idea and documented behavior only; zero code copied)* | Holding the Wayland listening socket in a parent process and passing it to each compositor instance (`--wayland-fd`) so reconnect-capable clients survive a compositor restart: independent MIT implementation in `crates/trellis-comp/src/session_wrapper.rs`. |
| **Qt Wayland compositor-restart support** (`QT_WAYLAND_RECONNECT`, Qt ≥ 6.6; D. Edmundson's write-up) | LGPL-3.0 / GPL *(environment-variable interface only)* | Qt6 apps reconnect to the new compositor after `trellis-reload`; Trellis exports the variable and skips relaunching apps whose old process reconnected. |
| **`shpool`** (`github.com/shell-pool/shpool`) | Apache-2.0 *(used as an external program via its CLI; no code included)* | Terminal sessions that outlive the compositor: Trellis terminals run `shpool attach`, and reloads reattach them; launcher programs also run in them through `attach --cmd` (`crates/trellis-comp/src/terminal_app.rs`) (`crates/trellis-comp/src/persistence.rs`). |
| **niri / Hyprland / sway** live config reload | GPL-3.0-or-later / BSD-3-Clause / MIT *(behavioral reference only)* | Apply configuration in-process instead of restarting; `trellis-reload` restarts the compositor only when its binary was upgraded. |

---

## Architectural Inspirations & References (Milestone 7: AI/MCP Helper Sandbox & Role-by-Connection)

Surveyed 2026-12-23 per Rule #5 before writing `crates/trellis-sandbox` and `trellis-supervisor::helpers`.

| Project | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **GNOME Mutter** (`meta-wayland-client.c` subprocess clients, `meta-service-channel.c`) | GPL-2.0-or-later *(design idea only; zero code copied)* | Spawning a trusted client with a pre-connected `socketpair` (`WAYLAND_SOCKET`) whose capabilities the server fixes, instead of letting the client claim them. Trellis's `ConnectionBinding::Assigned` is an independent MIT implementation of that idea for the supervisor socket. |
| **Flatpak** + **`wp_security_context_v1`** (`wayland-protocols`) | LGPL-2.1-or-later / MIT *(protocol semantics only)* | Metadata attached by the trusted launcher to a listener bind-mounted into the sandbox, never self-declared by the client. Planned model for giving helpers restricted Wayland access. |
| **wlroots / sway** (`wlr_security_context_v1`, `filter_global`) | MIT | Hiding privileged globals from security-context clients; reference for the future restricted Wayland listener. |
| **KDE KWin**, **COSMIC**, **Niri** (`client_is_unrestricted`, `-restricted` socket) | GPL-2.0+ / GPL-3.0 *(design ideas only; zero code copied)* | All three fully trust unsandboxed same-UID clients and restrict only sandbox-tagged ones (Niri also exposes a separate restricted socket), which confirmed that isolation must come from a sandbox, not from identifying the peer. |
| **Hyprland** (`DynamicPermissionManager`) | BSD-3-Clause *(cautionary reference; zero code copied)* | Identifies clients by `/proc/<pid>/exe`, as Trellis's old role check did; its own docs note an external sandbox is needed. This is the pattern `trellis-sandbox` replaces as the trust boundary. |
| **Linux Landlock LSM** (`docs.kernel.org/userspace-api/landlock.html`) | GPL-2.0 *(kernel ABI only)* | Filesystem, `RESOLVE_UNIX` (ABI 9), TCP, abstract-socket and signal scoping used by `trellis-sandbox::enforce`. |
| **firejail** (`etc/inc/disable-common.inc`, `disable-programs.inc`) and **Flatpak** (no home folder unless granted) | GPL-2.0-or-later / LGPL-2.1-or-later *(behavior only; zero code or text copied)* | The shield of the AI's programs (`trellis-sandbox::shield`): an allow-list like Flatpak's, and a list of places with keys, passwords and cookies, checked against firejail's, that no grant may open. |
| **`landlock`** crate (`github.com/landlock-lsm/rust-landlock`) | MIT OR Apache-2.0 *(dependency)* | Safe Landlock ruleset API with best-effort ABI compatibility. |
| **`seccompiler`** crate (`github.com/rust-vmm/seccompiler`) | Apache-2.0 OR BSD-3-Clause *(dependency)* | seccomp-bpf compilation and installation; Trellis splices an x32 guard after its architecture check. |

## Architectural Inspirations & References (Milestone 7: `trellis-mcp` Sandboxed MCP Client)

Surveyed 2026-12-23 per Rule #5 before writing `crates/trellis-mcp`. No code was copied; the client implements the public MCP specification directly.

| Project / Source | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Model Context Protocol specification `2026-07-28`** (modelcontextprotocol.io) | MIT (spec text) | Stdio framing (one JSON-RPC message per line, no embedded newlines, stdout reserved for protocol), stateless requests carrying `io.modelcontextprotocol/*` keys in `_meta`, the mandatory `server/discover`, the probe-then-fallback rules for legacy servers (fallback never keyed to one error code; no fallback after `UnsupportedProtocolVersionError` `-32022`), `resultType: "input_required"`, and the stdio shutdown order (close stdin, then `SIGTERM`, then `SIGKILL`). |
| **MCP specification `2025-11-25`** | MIT (spec text) | The legacy `initialize` / `notifications/initialized` handshake that `trellis-mcp` falls back to. |
| **`rmcp`** (official Rust SDK, github.com/modelcontextprotocol/rust-sdk) | Apache-2.0 | Reviewed for its `TokioChildProcess` stdio transport and typed service layer. Not used as a dependency: Trellis needs exact control of version negotiation, bounded line reads, refusing every server-initiated capability, and the workspace's no-panic rules. |
| **Claude Code / Claude Desktop MCP permission model** | Proprietary (behavior only) | Treating `readOnlyHint` and other tool annotations as untrusted hints: they only pick a default, and the user's per-tool `allow` / `confirm` / `deny` in `mcp.toml` always wins. |
| **Flatpak** (per-app grants) | LGPL-2.1-or-later (concept only) | Each MCP server runs with only the filesystem and network grants its `mcp.toml` entry declares, inside `trellis-sandbox`, with a private scratch `HOME`. |

## Architectural Inspirations & References (Milestone 7: `trellis-workshop` Co-Developer Loop)

Surveyed 2026-12-23 per Rule #5 before writing `crates/trellis-workshop`. No code was copied.

| Project / Source | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **KWin / GNOME Shell application matching** | GPL-2.0-or-later (concept only) | Matching windows to applications by their process and `.desktop` metadata rather than their title. Trellis goes one step further, from process to *project*: the git repository holding the window's executable, working directory, open files or command-line paths, including those of its descendants (a terminal's shell). |
| **i3 / sway** (`append_layout`, `assign`), **Hyprland** (`exec [workspace N silent]`), **tmuxinator**, **KDE Activities** | BSD-3-Clause / MIT / BSD-3-Clause / MIT / GPL-2.0-or-later *(behaviour only; zero code copied)* | Scenes: a program belongs to a workspace whatever is shown when its window opens (i3 by the window's properties, Hyprland by the process it started), and one readable file for each kind of work (tmuxinator). Trellis recognizes the windows by the systemd scope. |
| **VS Code, `JetBrains` IDEs, Helix** (project root detection) | MIT / Apache-2.0 / MPL-2.0 (concept only) | "The project is the nearest ancestor with `.git`", including `.git` *files* for worktrees and submodules. |
| **Claude Code** (`--print`, `--output-format json`, `--session-id` / `--resume`, `--allowedTools` / `--disallowedTools`) | Proprietary (CLI behavior only) | The worker drives Claude Code headless. Each project gets one resumable session, so context carries across remarks, and its own branch, so the user's checkout is never touched while it runs. |
| **Claude Code** Bash sandbox and `--restricted` (`code.claude.com/docs`: `sandboxing`, `sandbox-reference`, `settings-reference`), built on **bubblewrap** | Proprietary (CLI behavior only) / LGPL-2.0-or-later *(external program)* | The worker's limits: sandboxed commands without network, file tools confined to the clone. Its warning about git data written inside the sandbox is why the worker gets a clone. |
| **Git** (`git(1)` "Security" and `gitsecurityboundary(7)`: reading a repository someone else wrote through `upload-pack`) | GPL-2.0-only *(external program)* | The worker's commits are fetched from its clone; no git command of Trellis runs inside it. |
| **Claude Code** (`--add-dir`, the Read tool reading PNG images) and **GNOME Shell** (stopping screencasts when the lock screen comes up) | Proprietary (CLI behavior only) / GPL-2.0-or-later *(behavior reference only)* | Notes' pictures: the brief names each picture by path and Claude reads it with Read; the project's `images/` folder is passed with `--add-dir` because it lies outside the worktree. As GNOME re-checks at lock time instead of trusting a check made when capture started, `trellis-workshop note` asks the supervisor again after the capture and discards the picture if Privacy Blackout began. None of the surveyed desktops attaches pictures to feedback. No code was copied. |

## Architectural Inspirations & References (Milestone 7: `Super+N` Quick-Note Popup)

| Project / Source | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **GNOME Shell (`Main.pushModal`), KDE KRunner + KWin focus chain, Hyprland layer-surface focus, COSMIC `cosmic-launcher` / `cosmic-comp` focus stack** | GPL-2.0-or-later / GPL-2.0-or-later / BSD-3-Clause / GPL-3.0-only *(behavior read from upstream source; zero code copied)* | `Super+N` quick-note popup focus: all four keep (or restore) the window the user was looking at, and KWin/Hyprland/COSMIC hand focus back to the most recently focused window when the overlay closes. Trellis captures the target window id in the compositor at the chord (the popup is a real toplevel, as in KWin) and returns focus via a `dwl`-style focus history on close (`crates/trellis-shell/src/note_popup.rs`, `CompositorCore::unmap_window`). |

---

## Architectural Inspirations & References (Screen Capture: `ext-image-copy-capture-v1` & `trellis-shot`)

Surveyed 2026-12-23 per Rule #5 from the upstream sources before writing `crates/trellis-comp/src/capture.rs`, `crates/trellis-comp/src/wayland_headless/capture_protocol.rs` and `crates/trellis-shot`. No code was copied; the handlers implement the public protocol XML directly. The full notes are in the `//!` docs of `capture.rs`.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **`ext-image-copy-capture-v1`, `ext-image-capture-source-v1`, `ext-foreign-toplevel-list-v1`** (`wayland-protocols` staging) | MIT (protocol text) | The protocols Trellis serves: output and toplevel sources, the session/frame request rules (`duplicate_frame`, `no_buffer`, `already_captured`, `buffer_constraints`, `stopped`), and toplevel identifiers that must not be reused. The identifier spec's advice to include a generation value is why Trellis identifiers are `t1:<window id>:<generation>`. |
| **wlroots / sway** (`sway/server.c` `filter_global`, `is_privileged`) | MIT *(design reference)* | Capture globals are "privileged" and hidden by a global filter; sway hides them only from `wp_security_context_v1` clients. Trellis uses the same per-client filter mechanism (`GlobalDispatch::can_view`) but denies by default. |
| **niri** (`client_is_unrestricted`, `$WAYLAND_DISPLAY-restricted` socket, `block-out-from` rule, Security-Model wiki page) | GPL-3.0-or-later *(design ideas only; zero code copied)* | A second socket whose clients get different globals, with the trust decision made when the connection is accepted. Niri restricts its extra socket; Trellis inverts the idea and makes its extra socket the only one that can capture. Niri's documented stance that unsandboxed programs are trusted informed the honest-limits section. `block-out-from` is noted as future work. |
| **COSMIC (`cosmic-comp`)** (`client_not_sandboxed`) | GPL-3.0-only *(design reference only)* | Capture globals offered to every client without a security context; confirms that per-client filtering is the norm. |
| **Hyprland** (`DynamicPermissionManager`, `ecosystem:enforce_permissions`, `ScreenshareFrame.cpp`) | BSD-3-Clause *(cautionary reference; zero code copied)* | An opt-in executable-path allowlist for screencopy, which a same-UID process can satisfy. Trellis did not copy it as a trust boundary. Its refusal of workspace capture while the session is locked matches Trellis's lock rule. |
| **KDE KWin** (commit `0ea31ae7`, Plasma 6.8: removal of `X-KDE-DBUS-Restricted-Interfaces` checks) | GPL-2.0-or-later *(design reference only)* | KWin dropped desktop-file caller checks as pointless because users can override desktop files. This is evidence against an executable allowlist for `trellis-shot`. |
| **GNOME Shell / Mutter** (`DBusSenderChecker`, `inhibit_remote_access()` on the unlock dialog) | GPL-2.0-or-later *(behavior reference only)* | Its screenshot allowlist is self-described as an "artificial barrier". On the lock screen it stops running screencasts and refuses new ones, the behavior Trellis copies for blackout and lock. |
| **Smithay** (`image_capture_source` / `image_copy_capture`, PR #1902, unreleased after 0.7) | MIT | Confirmed that 0.7.0 has no capture handlers (and that 0.7's `foreign_toplevel_list` uses random identifiers), so Trellis implements the protocols on the `wayland-protocols` bindings Smithay re-exports. They could move to Smithay's modules once those are released. |
| **KeePassXC** (screen capture protection on Windows and macOS), **KWin** (`excludeFromCapture`) and **Hyprland** (`no_screen_share` window rule) | GPL-3.0; GPL-2.0-or-later; BSD-3-Clause *(documentation, behavior reference only; zero code copied)* | Windows that no picture shows (`trellis_proto::private_windows`). On other systems a password manager asks for it itself; Wayland has no such request, so the known ones are on a list here. |

## Mapping `xdg_toplevel`s at the initial commit (`trellis-comp`, 2026-12-23)

| Project | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **`dwl`** (`dwl.c`: `createnotify`, `commitnotify`, `mapnotify`) | GPL-3.0-only *(behavior reference only; zero code copied)* | Window rules (`applyrules`) run on the toplevel's `initial_commit`, when `app_id` is known, and again at map; creation only attaches listeners. Trellis now maps a toplevel into `CompositorCore` at its initial commit, so rule-floated popups never briefly tile and resize their neighbours. |
| **sway** (`sway/desktop/xdg_shell.c`: `wants_floating`, `handle_commit`) and **GTK** 3 (`gdkwindow-wayland.c`: size limits sent with the first buffer) | MIT / LGPL-2.1-or-later *(behavior reference only; zero code copied)* | A toplevel floats if it names a parent or if its least and greatest width or height are the same; a floating one chooses its size and its frame follows later changes. sway decides when the first buffer arrives; Trellis maps earlier, so it looks again until then. |
| **Niri** (`src/handlers/xdg_shell.rs`: `unmapped_windows`, `send_initial_configure`) | GPL-3.0-or-later *(behavior reference only; zero code copied)* | New toplevels wait outside the layout as "unmapped"; window rules are resolved and the first configure sent only after the initial commit. Trellis follows the same order (and, like niri, sizes the first configure from the real layout). |

## Where window rules put a window (`trellis-comp`, 2026-12-31)

Surveyed per Rule #0 before writing `workspace/rule_place.rs` and `trellis_proto::window_place`. No code was copied.

| Project | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **KWin** (`src/rules.h`, `src/rules.cpp`: `SetRule`, `checkGeometrySafe`, `checkPositionSafe`) | GPL-2.0-or-later *(behavior reference only; zero code copied)* | "Apply initially": a place or size holds when the window opens and is the user's afterwards. A position on a screen that is not there is ignored. |
| **Hyprland** (`src/desktop/rule/windowRule/`: static effects `move`, `size`, `center`, `monitor`, `group`; `WindowGroupMembership.cpp`) | BSD-3-Clause *(behavior reference only; zero code copied)* | Which things a rule can say; rules for groups, including one that keeps a window out of them; the later rule wins for each effect, and a place replaces "centred". |
| **Awesome** (`lib/ruled/client.lua`: `add_rule_source`, `high_priority_properties`, `geometry`) | GPL-2.0-or-later *(behavior reference only; zero code copied)* | What a program is started with comes before the rules; in Trellis that is a scene. Screen and tag are settled before the geometry. |

## The AI loop: `trellis-ai` and `trellis-desktop-mcp` (2026-12-23)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Model Context Protocol** (2026-07-28 *Lifecycle*, *Server → Tools*, *Transports → stdio*) | MIT (specification) | The desktop is served as an MCP server on stdio that answers both eras (`server/discover` and legacy `initialize`), annotates read-only tools with `readOnlyHint`, and reports tool failures as results with `isError` so the model can read them, keeping JSON-RPC errors for malformed requests. |
| **Claude Code CLI** (`--print`, `--output-format stream-json` with `--verbose`, `--mcp-config`, `--strict-mcp-config`, `--allowedTools`/`--disallowedTools`, `--tools`, `--setting-sources`, `--permission-mode dontAsk`, `--resume`) | Proprietary *(used as an external program; zero code copied)* | The brain runs headless with only the desktop server's tools: built-in tools, user settings, hooks and other servers are off; its `stream-json` events (`system/init`, `assistant` content blocks, `result`) become Trellis's provider-neutral `BrainEvent` stream. Its documented environment variables (`env-vars`, `memory`) turn off its memory, `CLAUDE.md` files and the advisor; its transcript's `api-request-shape` records (undocumented) show the tools a request really had. |
| **Antigravity CLI `agy`** (antigravity-cli 1.6.1: `--print`, `--input-format`/`--output-format stream-json`, `--settings`, `--conversation`, `--mode`; docs `cli/reference`, `cli/settings`, `cli/headless`, `mcp`, `permissions`) | Proprietary *(used as an external program; zero code copied)* | The Gemini provider runs `agy` headless with the prompt on stdin, in its own workspace folder without MCP servers, and with per-run `permissions` that allow nothing and deny commands, writes, URL execution/downloads and the user's MCP servers. Its docs name no way to turn off its web search, so it is a plain chat without the desktop. Its `init` / `step_update` / `result` events map onto `BrainEvent`. |
| **OpenAI Chat Completions API** (`tools`, `tool_calls`, `role: "tool"` messages, `image_url` content parts) | Proprietary specification *(protocol only)* | The local provider's agent loop: MCP tools offered as functions (their `inputSchema` as `parameters`), each tool call run against the desktop server and its result posted back, images only as user-message parts. |
| **llama.cpp `llama-server`** (`tools/server/README.md`: `/v1/chat/completions`, `--jinja` tool calls, `GET /props` `modalities.vision`, 503 while loading) | MIT *(used over HTTP; zero code copied)* | The local provider's default endpoint and its availability rules: a refused connection or 503 means "not running yet", and screenshots go back as images only when a vision projector is loaded. |
| **`LiteLLM` router fallbacks / `OpenRouter` provider routing** | MIT / proprietary *(behavior only)* | An ordered fallback chain that moves on when a provider errors with auth, quota or outage failures; Trellis adds that it never falls back once a reply has started, so one question never gets two answers. |
| **`ureq`** 3.x | MIT OR Apache-2.0 | Blocking HTTP/1.1 client for the local provider (no TLS features: the endpoint is plain HTTP on this machine). |
| **wayland-client** (`conn.rs`: `blocking_read`) | MIT | After a ready `poll`, a read that queues no events for this queue reports `WouldBlock`; wayland-client's own loop treats that as "0 events, retry". `trellis-shot`, the note popup and the lock screen now do the same instead of failing. |

## The AI acting on the desktop (`trellis_proto::ai_actions`, `trellis-supervisor::actions`, `trellis-comp::ai_actions`, 2026-12-23)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Token bucket / GCRA** (ITU-T I.371 "virtual scheduling") | Published algorithm; no code copied | `trellis-supervisor::action_limits`: one "full again at" time per bucket, whole-number arithmetic, time passed in. |
| **Mutter** and **KWin** focus stealing prevention | GPL-2.0-or-later *(behavior reference only, from general knowledge; zero code copied)* | A window opened without a recent user action does not take the focus from another application's. `trellis-comp::wayland_headless::ai_windows` applies it to windows of AI-started applications. |
| **niri** (`niri-ipc`: `Request::Action`, `Action::{FocusWindow, MoveWindowToWorkspace, CloseWindow}`) | GPL-3.0-or-later *(behavior reference only; zero code copied)* | Typed actions with one reply each, windows named by an id that stays the same while the window is open, and its warning that "the focused window" can change between two requests. Trellis requires the id and leaves out niri's `Spawn { command }`. |
| **sway** (`swaymsg`) / **Hyprland** (`hyprctl dispatch`) | MIT / BSD-3-Clause *(behavior reference only; zero code copied)* | Window addressing by id. Both also run commands over the same socket, which Trellis deliberately has no message for. |
| **Desktop Entry Specification** ("Desktop File ID") and `gtk-launch` | Specification / LGPL-2.1-or-later *(behavior only)* | Launching by desktop-file id: `/` below `applications/` becomes `-`, the first data directory wins, `Hidden` hides. The id is the only thing a launch request can carry. |
| **Model Context Protocol** (*Tools*, `ToolAnnotations`) | MIT (specification) | `readOnlyHint` / `destructiveHint` / `idempotentHint` on every tool, treated as hints only: permission is decided in the supervisor and compositor. |
| **Antigravity CLI `agy`** (docs `permissions`; bundled `docs/rules.md`) | Proprietary *(used as an external program)* | Per-tool `mcp(trellis/TOOL)` allow rules from the user's tiers, and the workspace `AGENTS.md` as the way to give it the shared system prompt. |
| **`logrotate`** | GPL-2.0-or-later *(behavior only)* | One rotated file bounds the audit log. |

## Commands the AI proposes (`trellis_proto::{confirm, terminal_command}`, `trellis-supervisor::confirm`, `trellis-shell::chat::confirm`, 2026-12-23)

From general knowledge of these projects; no code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **"Trojan Source"** (CVE-2021-42574), **Unicode TR36 / TR39** | Published research / specification | Reviewed text can differ from what runs (reordering, invisible and confusable characters); only printable ASCII can be proposed. |
| **`polkit`** (`pkexec` and its authentication agents) | LGPL-2.0-or-later *(behavior only)* | The dialog names the exact program, and the decision goes from the user's agent to the authority, never through the program that asked. |
| **Firefox** (`security.dialog_enable_delay`) and **Chromium** permission prompts | MPL-2.0 / BSD-3-Clause *(behavior only)* | Security prompts ignore input for a moment after they appear. |
| **POSIX Shell Command Language** (`sh -c` operands, *Quoting*, *Redirection*) | Specification | The command is one argument of a fixed script; which redirects overwrite. |
| **Claude Code CLI reference** (`--mcp-config`) | Proprietary *(used as an external program)* | It takes a file as well as JSON, and a server's `env` is set for that server only, which keeps the question's token off the command line. |
| **`shpool`** (`attach --cmd`) | Apache-2.0 *(used as an external program)* | A session that starts with a program of its own; its value is split by POSIX quoting. |

## Shell text rendering (`trellis-shell::text`, 2026-12-23)

| Project | Upstream License | What Trellis took |
| :--- | :--- | :--- |
| **waybar** (GTK CSS `font-family`) and **hyprlock** (`font_family` label option) | MIT / BSD-3-Clause *(behavior reference only; zero code copied)* | Both lay text out with Pango, which resolves the family through fontconfig, so generic aliases (`sans-serif`, `monospace`) follow the user's fontconfig setup. Trellis keeps that contract (`theme.font_family`, `bar.font_family`) and the CSS 96-DPI point-to-pixel rule, multiplied by the output's integer scale. |
| **fuzzel** / **fcft** (`codeberg.org/dnkl/fcft`) | MIT *(design reference; zero code copied)* | Font pattern → `FcFontMatch` primary face, `FcFontSort` list for per-glyph fallback, glyphs rasterized to 8-bit coverage masks and composited onto `wl_shm` buffers. Trellis follows the same shape through the `fc-match -s` CLI (no C linking), keeping only fallbacks with the primary's weight and slant. |
| **COSMIC** `cosmic-text` | MIT OR Apache-2.0 *(evaluated, not used)* | Full shaping/layout engine with its own `fontdb` database; rejected because it bypasses fontconfig aliases and adds several crates Trellis does not otherwise build. `fontdue` and `ab_glyph` (MIT/Apache) were rejected for lacking shaping (kerning) and hinting; `swash` (MIT/Apache) for adding a second font parser next to `skrifa`. |
| **`skrifa`** + **`read-fonts`** (`github.com/googlefonts/fontations`) | MIT OR Apache-2.0 *(dependency)* | Font parsing, `cmap`, metrics, outlines and light (vertical-only) hinting. |
| **`harfrust`** (`github.com/harfbuzz/harfrust`, Rust port of HarfBuzz) | MIT *(dependency)* | Text shaping: GPOS kerning, GSUB ligatures, mark positioning. |
| **`vello_cpu`** (`github.com/linebender/vello`) | Apache-2.0 OR MIT *(dependency)* | Anti-aliased path filling of glyph outlines into coverage masks. All three crates are the stack `egui`/`epaint` 0.37 already builds into `trellis-shell`, so the change adds no crates to `Cargo.lock`. |
| **Noto Sans** (`github.com/notofonts/latin-greek-cyrillic`), test subset only | SIL OFL 1.1 *(bundled test asset)* | `crates/trellis-shell/tests/fonts/NotoSans-TestSubset.ttf` (Latin subset made with fontTools, license in `OFL.txt` beside it) so text tests never depend on the host's installed fonts. Never shipped or loaded at runtime. |

## Layout transactions for tiled windows (`trellis-comp`, 2026-12-23)

| Project | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **sway** (`sway/desktop/transaction.c`: `transaction_commit`, `view_save_buffer`, `transaction_notify_view_ready_by_serial` / `_by_geometry`, `handle_timeout`) | MIT *(behavior reference only; zero code copied)* | Relayouts become transactions: configures go out at once, affected views are drawn from saved buffers at their old geometry, a view is ready when it commits the acked configure serial (`Xwayland` views: when they commit the requested geometry), and a 200 ms timer (`txn_timeout_ms`) applies the layout anyway. Destroyed views keep their saved buffer until the transaction applies. Trellis follows this model in `crate::transaction` (merging later relayouts into the pending transaction instead of queueing them, with a fixed deadline). |
| **Niri** (`src/utils/transaction.rs`: `Transaction`, `TIME_LIMIT`; `ClosingWindow`) | GPL-3.0-or-later *(behavior reference only; zero code copied)* | Resizes that must appear together share a transaction with a 300 ms deadline "to avoid hanging when a client fails to respond to a configure promptly"; niri blocks client commits (Smithay `Blocker`) instead of saving buffers, and draws closing windows from a snapshot. Trellis keeps clients unblocked (sway's saved buffers) and snapshots closing tiled windows the same way. |
| **sway** (`sway/desktop/xdg_shell.c` `handle_unmap` → `view_unmap`) and **foot** (`wayland.c` `wayl_win_destroy`: null-buffer commit before `xdg_toplevel` destroy) | MIT *(behavior reference only; zero code copied)* | A null-buffer commit unmaps a toplevel: its last frame becomes the closing ghost and it leaves the layout at once, so a client that unmaps before destroying (foot) never leaves a tiled window card with nothing drawn on it. |

## Stay awake: idle inhibitors and the logind sleep block (`trellis-comp`, 2026-12-23)

Surveyed per Rule #5 before writing `crates/trellis-comp/src/stay_awake.rs` and `crates/trellis-comp/src/wayland_headless/idle_inhibit.rs`; the full notes are in the `//!` docs of `stay_awake.rs`. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **sway** (`sway/desktop/idle_inhibit_v1.c`: `sway_idle_inhibit_v1_is_active`, `sway_idle_inhibit_v1_check_active`) | MIT *(behavior reference only; zero code copied)* | An app's inhibitor counts only while its view is visible; a surface with no view counts as invisible; a mapped layer surface counts; while the session is locked only lock-surface inhibitors count. "Any active inhibitor" drives `wlr_idle_notifier_v1_set_inhibited`, which re-arms idle timers when inhibition ends. Trellis applies the same rules except the first, and restarts the idle-lock countdown when inhibition ends. |
| **Chromium** (`zwp_idle_inhibit_manager.cc`, `power_save_blocker_linux.cc`), **KWin** (`idle_inhibition.cpp`) and **Mutter** (`meta-wayland-idle-inhibit.c`), read 2026-12-30 | BSD-3-Clause / GPL-2.0-or-later *(behavior reference only; zero code copied)* | A browser holds one inhibitor for all its windows. KDE and GNOME count it by window too, but also take requests over D-Bus that hold for the whole session. Trellis therefore counts an app's inhibitor on every workspace. |
| **niri** (`src/dbus/freedesktop_screensaver.rs`), **Chromium** (`power_save_blocker_linux.cc`), read 2026-12-30 | GPL-3.0-or-later / BSD-3-Clause *(behavior reference only; zero code copied)* | Serving `org.freedesktop.ScreenSaver`: both object paths, no cookie 0, requests end with their caller's connection; one request per video, so ending one leaves the others. |
| **Niri** (`src/niri.rs`: `refresh_idle_inhibit`) | GPL-3.0-or-later *(behavior reference only; zero code copied)* | Dead inhibiting surfaces are dropped with `is_alive()` on every refresh, because Smithay only reports an explicit `destroy`; only surfaces shown on an output count. |
| **Hyprland** (`src/input/IdleInhibitor.cpp`: `recheckIdleInhibitorStatus`, `isWindowInhibiting`) | BSD-3-Clause *(behavior reference only; zero code copied)* | Inhibitors are matched over a window's whole surface tree, so one on a video subsurface counts for its window (Trellis resolves subsurfaces to their root). Its `idleinhibit` window rules are a per-window manual mode; Trellis's manual mode is global. |
| **KDE Plasma** (battery applet "Manually block sleep and screen locking", PowerDevil) and **GNOME** (Caffeine extension; `gnome-session` `Inhibit` `idle` vs `suspend` flags) | GPL-2.0-or-later *(behavior reference only)* | Two separate things to hold off, screen lock/blanking and suspend, which became the `idle` and `sleep` levels. |
| **systemd-logind** (`systemd.io/INHIBITOR_LOCKS`, `org.freedesktop.login1(5)`) | LGPL-2.1-or-later *(public D-Bus API)* | `Manager.Inhibit(what, who, why, "block")` returns a file descriptor that holds the lock until closed, so a crashed compositor never leaks it; `handle-lid-switch` (block only) is needed because a plain `sleep` lock does not stop lid-close handling by default; the polkit check is never interactive, and a refused lock is reported, not retried in a loop. Same call shape as `trellis-supervisor`'s `delay` lock. |

### The cup on the bar and levels with an end (2026-12-25)

For `crates/trellis-shell/src/stay_awake.rs`; the notes are in its `//!` docs. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **waybar** (`idle_inhibitor` module) | MIT *(behavior reference only)* | Always on the bar, one icon per state, a click changes it. |
| **KDE Plasma** (power applet) and **GNOME** (Caffeine extension) | GPL-2.0-or-later *(behavior reference only)* | Naming the app that keeps the computer awake; blocking for a chosen time beside "no end", with the time left shown. |
| **Linux** `clock_gettime(2)`, `CLOCK_BOOTTIME` | *(public interface)* | The end of a level counts on while the machine sleeps and ignores a changed wall clock. |

### Dark screens and the battery valve (`trellis-comp`, 2026-12-23)

For `screen_power.rs`, `awake_battery.rs` and `awake_reload.rs` in `crates/trellis-comp/src/`; the full notes are in their `//!` docs. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **swayidle** with **swaylock** (`timeout … 'output * power off' resume …`) | MIT *(behavior reference only)* | Screen-off after input idleness, any input powers it back on; built into the compositor, which knows both the lock and the last input. |
| **KWin** (`DpmsInputEventFilter`) | GPL-2.0-or-later *(behavior reference only)* | A key press, click or motion that wakes the displays is consumed instead of reaching a window; key releases pass and do not wake. Trellis does the same, on the lock screen too. |
| **systemd-logind** (`src/login/logind-button.c`, `button_recheck`) | LGPL-2.1-or-later *(behavior reference only)* | logind keeps rechecking the lid while it is closed, so releasing the block with the lid already shut lets the machine suspend. |
| **UPower** (`UPower.conf` percentage thresholds), **PowerDevil**, **gsd-power** | GPL-2.0-or-later *(behavior reference only)* | Separate falling warning and action thresholds, judged only while discharging, one warning per crossing, several batteries combined by energy. |
| **systemd** `INHIBITOR_LOCKS` and **`systemd-inhibit`** | LGPL-2.1-or-later *(public documentation; behavior reference only)* | `crates/trellis-comp/src/awake_reload.rs`: a lock lasts until every copy of its descriptor is closed, so a short-lived helper process holding a duplicate keeps sleep blocked while the compositor reloads. |
| **Linux** `Documentation/ABI/testing/sysfs-class-power` | GPL-2.0 *(public ABI)* | `/sys/class/power_supply` attributes; `scope` = `Device` marks peripheral batteries, which must not count. |

## `Super+R` bemenu launcher and free layer surfaces (`trellis-comp`, 2026-12-23)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **bemenu** 0.6.23 (`github.com/Cloudef/bemenu`; `bemenu --help`, `man bemenu`) | GPL-3.0-or-later / LGPL-3.0 library *(run as an external program; zero code copied)* | The default `Super+R` menu. `trellis-comp::launcher` maps the bar font and theme palette onto its flags (`--fn`, `-H`, `-B`/`--bdr`, `--tb/--tf`, `--fb/--ff`, `--nb/--nf`, `--ab/--af`, `--hb/--hf`, `--sb/--sf`, `--cb/--cf`, `--fbb/--fbf`, `--scb/--scf`), centers it with `-c -W 0.4`, keeps it clear of exclusive zones with `-n`, and sets `BEMENU_BACKEND=wayland`. |
| **j4-dmenu-desktop** 3.2 (`github.com/enkore/j4-dmenu-desktop`; `--help`, man page, checked by running it) | GPL-3.0-or-later *(run as an external program; zero code copied)* | Lists `.desktop` apps into the menu, with `--usage-log` frequency sorting, `--term-mode=kitty` for `foot`, `--no-generic`. Its `--dmenu` value is run as `$SHELL -c <value>`, so Trellis single-quotes every word and refuses any character that is not literal inside single quotes in sh/bash/zsh/fish/nu; its `--wrapper` value is split on whitespace and `execvp`ed with the app's argv appended (no shell), which `trellis-shell --exec-app` receives. |
| **sway / `dwl` default configs** and the **sway wiki** ("Launchers") | MIT / GPL-3.0 *(convention only)* | Tiling compositors bind a key to an external `dmenu`-style launcher (`wmenu-run`, `bemenu-run`, `j4-dmenu-desktop`) rather than drawing their own; Trellis does the same and keeps `[launcher] command` as the escape hatch. |
| **wlr-layer-shell-unstable-v1** (v4 protocol text) and **wlroots** `wlr_scene_layer_surface_v1_configure` (`types/scene/layer_shell_v1.c`) | MIT *(behavior reference only; zero code copied)* | `trellis-comp::layer_geometry`: size 0 stretches between opposite anchors minus margins, one-edge anchors use that edge's margin, both-or-neither centers a fixed size, `exclusive_zone = -1` uses the full output and everything else the area left by other zones, and an exclusive zone counts only for an edge or an edge plus both perpendicular edges. |
| **sway** (`sway/desktop/layer_shell.c`), **`dwl`** (`arrangelayers`), **Niri** (layer focus) | MIT / GPL-3.0 / GPL-3.0-or-later *(behavior reference only; zero code copied)* | Exclusive keyboard focus goes to the topmost mapped `top`/`overlay` layer surface asking for it and returns to the focused window when it unmaps; the window-management focus is left alone. `on_demand` click-to-focus (Niri) is not implemented yet. |

## Session autostart, polkit agent and desktop identity (`trellis-comp --session`, 2026-12-23)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Desktop Application Autostart Specification** 0.5 (`specifications.freedesktop.org/autostart-spec/latest/`) | Public specification | `trellis-comp::autostart::desktop`: `$XDG_CONFIG_HOME/autostart` then `$XDG_CONFIG_DIRS/autostart`; for one file name only the most important directory's file is used (so a user `Hidden=true` copy disables a system entry); `OnlyShowIn`/`NotShowIn`; a non-empty `TryExec` that is not installed means "MUST NOT be autostarted". |
| **Desktop Entry Specification** (recognized keys, `Exec` key) | Public specification | `$XDG_CURRENT_DESKTOP` is a colon-separated list matched in order against `OnlyShowIn`/`NotShowIn`, set by the login manager from the session file's `DesktopNames` (now `Trellis`). `Exec=` field codes go through the one shared expander, moved from `trellis-shell` to `trellis_proto::desktop_exec`. |
| **GNOME `gnome-session`** (`X-GNOME-Autostart-enabled`) and **systemd** `systemd-xdg-autostart-generator` | GPL-2.0-or-later / LGPL-2.1-or-later *(behavior reference only; zero code copied)* | `X-GNOME-Autostart-enabled=false` disables an entry even though the spec does not define it; the generator was considered and not used, because its services know nothing about compositor reloads and would apply `OnlyShowIn=KDE` to the only installed polkit agent. |
| **systemd "Desktop Environment Integration"** (`systemd.io/DESKTOP_ENVIRONMENTS/`) and `systemd.unit(5)` escaping | LGPL-2.1-or-later *(convention only)* | Each app gets its own transient scope in `app.slice`: `app-trellis-<AppID>-<RANDOM>.scope`, AppID escaped like `systemd-escape` (`-` → `\x2d`). The page marks the `<launcher>` part as kept for compatibility; Trellis keeps it so `journalctl --user -u 'app-trellis-*'` finds every app it started. Output goes to the journal through `systemd-cat` inside the scope. |
| **niri** (`resources/niri-session`, `src/main.rs`) | GPL-3.0-or-later *(behavior reference only; zero code copied)* | The session sets `XDG_CURRENT_DESKTOP` itself and imports `WAYLAND_DISPLAY DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE` into `systemctl --user` and `dbus-update-activation-environment`, unsetting them at exit; `trellis-session` already did this and now also sets `XDG_SESSION_DESKTOP=Trellis` and `DESKTOP_SESSION=trellis`. `spawn-at-startup` runs once. |
| **Hyprland** (`src/Compositor.cpp`: `initServer`, `startCompositor`, `cleanEnvironment`) and **sway** (`sway/main.c`, wiki "Systemd integration") | BSD-3-Clause / MIT *(behavior reference only; zero code copied)* | Hyprland sets `XDG_CURRENT_DESKTOP=Hyprland` only when unset and pushes the session variables to systemd and D-Bus (Trellis's autostart environment likewise fills the identity only when missing); `exec-once` runs once. sway sets none of them and leaves the import to the config; its `exec_always` reruns on every reload with no crash guard, which is what Trellis's "restart only what the reload killed, give up after 3 quick exits" rule avoids. |
| **KDE Plasma 6** (`plasma-polkit-agent.service`), **polkit-gnome**, **lxqt-policykit**, **mate-polkit** | GPL-2.0-or-later / LGPL-2.0-or-later *(run as external programs; zero code copied)* | The polkit agent is a session component, not an autostart app: Plasma runs `polkit-kde-authentication-agent-1` as a user service even though its autostart file says `OnlyShowIn=KDE`. Trellis starts it the same way from a scope (`[session] polkit_agent`, falling back to the other agents' standard paths) and floats the dialogs with a default window rule. |

## System tray: `StatusNotifierItem` watcher, host and dbusmenu popup (`trellis-shell`, 2026-12-23)

Surveyed per Rule #5 before writing `crates/trellis-tray`; the full notes are in the `//!` docs of its `lib.rs`, `watcher.rs` and `menu.rs`, of `icon.rs` in `trellis-draw` and of `tray/menu_ui.rs` in `trellis-shell`. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **`StatusNotifierItem` specification** (freedesktop draft; KDE's `org.kde.StatusNotifierWatcher`/`Item`/`Host` D-Bus XML) and the **dbusmenu** interface (`com.canonical.dbusmenu.xml` from `libdbusmenu`) | Spec text (freedesktop / LGPL-3.0 XML) *(public D-Bus interfaces only)* | The wire contract: watcher methods, properties and signals; item properties and `New*` signals; `IconPixmap` as `a(iiay)` ARGB32 in network byte order; `GetLayout`'s `(u(ia{sv}av))` reply with `type`/`label`/`enabled`/`visible`/`toggle-type`/`toggle-state`/`children-display` and their defaults; `AboutToShow` and `Event(id, "clicked", v, u)`. |
| **KDE Plasma** (`kded` `statusnotifierwatcher`, Plasma system tray) | LGPL-2.0-or-later / GPL-2.0-or-later *(behavior reference only)* | Ids published as `<service><object path>`, duplicate registrations ignored, items and hosts dropped on `NameOwnerChanged`; opening the menu when `Activate` fails on an item that has one. |
| **`kded6`** (KDE Plasma's watcher) | LGPL-2.0-or-later *(behavior seen on a live session; zero code copied)* | Waits for the watcher's name and gets it directly from a bar that ends; takes registrations for other connections by bus name (`adopt.rs`). |
| **waybar** (`src/modules/sni/{watcher,host,item}.cpp`) | MIT *(behavior reference only; zero code copied)* | Running its own watcher (waybar takes the name over from a replaceable owner; Trellis only claims it when free), registering `org.kde.StatusNotifierHost-<pid>`, re-reading properties on every `New*` signal, hiding `Passive` items, accepting an object path as the `service` argument (`libappindicator`/Ayatana). |
| **swaybar** (`swaybar/tray/{watcher,host,item,icon}.c`) | MIT *(behavior reference only; zero code copied)* | The same watcher rules; `ntohl` pixmap conversion; choosing a pixmap by target size (swaybar takes the nearest; Trellis the next larger, else the largest); an own XDG icon-theme lookup (`index.theme` `Directories`/`Size`, `Inherits`, `hicolor`, `pixmaps`, `$XDG_DATA_DIRS`). swaybar draws no menus and calls `ContextMenu`; Trellis keeps that as the fallback for items without a dbusmenu. |
| **COSMIC** (`cosmic-applet-status-area`) and **GNOME Shell AppIndicator extension** | GPL-3.0-only / GPL-2.0-or-later *(behavior reference only; zero code copied)* | Start a watcher when none exists and draw the dbusmenu in the shell's own popup instead of asking the app to. |
| **`system-tray` crate** (ironbar, `github.com/JakeStanger/system-tray`) | MIT *(behavior reference only; zero code copied)* | A Rust + `zbus` SNI client parsing dbusmenu layouts from `zvariant` values, confirming the property names and defaults. |
| **XDG Icon Theme Specification** and **XDG Base Directory Specification** | Spec text *(public specification)* | Theme search order and roots (`~/.icons`, `$XDG_DATA_HOME/icons`, `$XDG_DATA_DIRS/icons`, `pixmaps`), `hicolor` as the final fallback; the user's theme from `gtk-icon-theme-name` (GTK `settings.ini`) or `[Icons] Theme` (`kdeglobals`). |
| **WCAG 2.2** (relative luminance and contrast ratio) and the **symbolic icons** of GTK and KDE | Spec text *(public specification)* / LGPL *(behavior reference only)* | When a dark, colourless tray icon is too close to the bar's background, and drawing it in the bar's text colour then (`tray/icon.rs`, `readable_on`). |

## The bar's event loop (`trellis-shell::bar_loop`, 2026-12-25)

Surveyed per Rule #5; the notes are in the `//!` docs of `bar_loop.rs`. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **`timerfd_create(2)`**, **`inotify(7)`**, **`eventfd(2)`** | Manual pages *(public API)* | One `poll` for everything the bar shows; a wall-clock timer that also fires when the clock is set or after a sleep. |
| **Linux** (`drivers/video/backlight/backlight.c`, `sysfs-class-backlight`) | GPL-2.0 *(behavior reference only)* | Brightness changes are announced on the sysfs files, so nobody has to read them at intervals. |
| **waybar** and **swaybar** | MIT *(behavior reference only)* | Sleeping until the clock's next change; one `poll` loop for the bar. |

## Desktop notifications and on-screen display (`trellis-shell`, 2026-12-23)

Surveyed per Rule #5 for `crates/trellis-notify` and `osd.rs` in `trellis-shell`; notes are in their `//!` docs. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Desktop Notifications Specification** (`specifications.freedesktop.org/notification-spec/latest/`) | Public specification | The D-Bus interface: ids and `replaces_id`, hints, image precedence (`image-data`, `image-path`, `app_icon`, `icon_data`), close reasons, critical notifications not expiring, the default action. |
| **mako** (`wayland.c`, `dbus/xdg.c`, `mako(5)`) | MIT *(behavior reference only; zero code copied)* | One layer surface with an input region covering only the notifications, and a placeholder counting hidden ones. |
| **dunst** (`dunst(5)`) | BSD-3-Clause *(behavior reference only; zero code copied)* | Pausing the timeout under the pointer, critical notifications passing a pause, a bounded in-memory history. |
| **GNOME Shell** (`js/ui/messageTray.js`) | GPL-2.0-or-later *(behavior reference only; zero code copied)* | Only critical notifications pop up with banners off; lock-screen details are opt-in; notifications are capped, oldest dropped first. |
| **KDE Plasma** and **GNOME Shell** on-screen displays | GPL-2.0-or-later *(behavior reference only; zero code copied)* | Volume and brightness on a short-lived, non-interactive overlay separate from notifications. |
| **Linux `sysfs-class-backlight` ABI** | Kernel documentation | `brightness` / `max_brightness` as the brightness source. |

## Look and Motion (`trellis-comp/src/look`)

| Project | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **sway** (`sway/tree/view.c`: `view_autoconfigure`, 1.10) | MIT *(behavior reference only; zero code copied)* | The client is sized to its tile minus the border on every side (at least one pixel); a fullscreen view gets the whole output and no border. |
| **Hyprland** (`example/hyprland.conf`, v0.50.0) | BSD-3-Clause *(default values as reference; zero code copied)* | Corner radius 10, a 2 px gradient border on the focused window, a soft dark shadow, windows opening and closing with a small "pop" on an ease-out curve, and a plain fade between workspaces. |
| **niri** (wiki: *Configuration: Animations*, *Configuration: Layout*) | GPL-3.0-or-later *(documented behavior only; zero code copied)* | 150 ms ease-out window animations, a downward-offset soft shadow, cutting the shadow out from behind the window, rounding animated sizes to physical pixels. |
| **SwayFX** (`README.md`) | MIT *(option set as reference; zero code copied)* | `corner_radius` and `shadow_*` as plain per-theme settings; no compositor shadow around clients that draw their own. |
| **J. Jimenez**, "Next Generation Post Processing in Call of Duty: Advanced Warfare" (SIGGRAPH 2014) | Published formula | Interleaved gradient noise, used to dither the default backdrop so it shows no banding. |
| **`zune-jpeg`** (`github.com/etemesi254/zune-image`) | MIT OR Apache-2.0 OR Zlib *(dependency)* | JPEG wallpapers. Already in the dependency tree through `image`. |
| **NOAA Global Monitoring Laboratory**, "General Solar Position Calculations" (`gml.noaa.gov/grad/solcalc/solareqns.PDF`) | Public domain (US government); published formulas | The zenith angle, and 90.833 degrees as the zenith at sunrise and sunset, for `trellis_proto::daylight`. |
| **IANA time zone database** (`zone1970.tab`, `zone.tab`, `tzdata.zi`) | Public domain *(the system's installed copy is read at run time)* | Coordinates of the time zone's city, and links from older zone names. |
| **US Naval Observatory**, "Computing Approximate Solar Coordinates" and rise and set times (`aa.usno.navy.mil`) | Public domain (US government); published formulas | The sun's declination and the equation of time; reference values in the sunrise and sunset tests. |

## Night light (`trellis_proto::night_light`; `trellis-comp`: `night_light`, `wayland_drm::night_light`, 2026-12-30)

Surveyed per Rule #0 and #5; the full notes are in the `//!` docs of `crates/trellis-proto/src/night_light.rs` (colour and timing) and `crates/trellis-comp/src/night_light.rs` (gamma table or drawing pass). `channel_factors` is a port of one MIT function; nothing was copied from the GPL projects.

| Project | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **wlsunset** (`git.sr.ht/~kennylevinsen/wlsunset`, `color.c`: `calc_whitepoint`, `illuminant_d`, `planckian_locus`; `main.c`: `fill_gamma_table`) | MIT, Copyright 2020 Kenny Levinsen *(one function ported to Rust for 1700 K to 6500 K; notice below)* | The white of a temperature: the CIE daylight locus above 4000 K, the Planckian locus below 2500 K, a cosine blend between, as sRGB factors scaled to a largest of 1; a gamma table that is a straight line times the factor; the table set once per output and again only when the temperature moves. |
| **KWin** (`src/plugins/nightlight/nightlightmanager.cpp`, `constants.h`; `src/backends/drm/drm_output.cpp`: `setChannelFactors`) | GPL-2.0-or-later *(behavior reference only; zero code copied)* | 6500 K by day and 4500 K at night, 30 minutes of transition starting at sunset, kelvin interpolated linearly; a two-second "quick adjust" for every other change; updates in small kelvin steps; inhibit and preview, which became `pause` and `warm`. Three channel factors per output go into the CRTC's colour pipeline when the driver takes them, otherwise through a shader: the order Trellis follows. |
| **GNOME** (`gnome-settings-daemon`, `plugins/color/gsd-night-light.c`; `mutter`, `src/backends/meta-color-device.c`) | GPL-2.0-or-later *(behavior reference only; zero code copied)* | "Disabled until tomorrow", which ends by itself; every change smoothed over seconds; 1700 K as the warmest setting; the gamma ramp computed from the temperature and programmed through KMS. |
| **niri** (`src/backend/tty.rs`: `GammaProps`) | GPL-3.0-or-later *(behavior reference only; zero code copied)* | The gamma table is reset when a CRTC is taken and set again when the session comes back from another VT; `CTM` only as a last resort, because some drivers apply it per plane. |
| **Hyprland** and **hyprsunset** (`src/protocols/CTMControl.cpp`; `hyprsunset/src/Hyprsunset.cpp`) | BSD-3-Clause *(behavior reference only; zero code copied)* | One colour matrix per monitor, back to identity when its owner leaves, faded by the compositor and not by the tool. |
| **sway / wlroots** (`sway/server.c`: `wlr_gamma_control_manager_v1`) | MIT *(behavior reference only; zero code copied)* | One owner of an output's gamma table at a time. Trellis is that owner itself for now; `wlr-gamma-control` for other tools is not offered. |
| **KDE Plasma** (Night Light applet), **GNOME** (quick setting) and **waybar** (recipes for wlsunset) | GPL-2.0-or-later; GPL-2.0-or-later; MIT *(known behavior only; source not read, zero code copied)* | The moon in the bar (`trellis-shell` `night_light`): a look of its own for on, waiting and paused; one click switches; the tooltip says what it does now. |

wlsunset's notice, for the ported function: Copyright 2020 Kenny Levinsen. Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions: The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## Chat panel, event stream and spoken replies (`trellis-shell::chat`, `trellis-ai ask --events`, 2026-12-23)

Surveyed per Rule #5; notes are in the `//!` docs of `chat/mod.rs`, `chat/clean.rs`, `chat/markdown.rs`, `chat/fonts.rs`, `chat/group.rs` and `trellis_proto::ai_events`. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **SwayNotificationCenter** (`github.com/ErikReider/SwayNotificationCenter`) | GPL-3.0 *(behavior reference only; zero code copied)* | A resident process whose hidden panel a client toggles, on a layer surface that takes the keyboard when it opens. |
| **niri**, **sway** and **Hyprland** (layer-shell focus handling) | GPL-3.0; MIT; BSD-3-Clause *(behavior reference only; zero code copied)* | An `on_demand` layer surface has the keyboard from opening or a click until a window is focused; an `exclusive` one goes first. |
| **fuzzel** (`codeberg.org/dnkl/fuzzel`) | MIT *(behavior reference only; zero code copied)* | Key repeat on the client from `wl_keyboard.repeat_info` with a timer; a newer key takes the repeat over. |
| **wlr-layer-shell-unstable-v1** (v4 protocol text) | MIT *(public protocol)* | `exclusive` keyboard interactivity on the `top` layer; size 0 between opposite anchors; exclusive zone 0 keeps clear of the bar. |
| **Claude Code** headless and streaming documentation (`code.claude.com/docs`) | Documentation *(interface only)* | `--include-partial-messages` and the `stream_event` → `content_block_delta` → `text_delta` shape that become `delta` events. |
| **CommonMark** 0.31 specification | CC-BY-SA-4.0 *(specification)* | Which characters delimit emphasis, code spans, fences, lists and links in the small subset the panel lays out. HTML is shown as text. |
| **Trojan Source** (CVE-2021-42574) and **ECMA-48** | Paper / standard | Why bidirectional overrides and escape sequences are removed from replies, not only C0 control characters. |
| **earlyoom** (`kill.c`), **systemd-oomd** (`src/oom/`), **GNOME System Monitor** (`procactions.cpp`) and **KDE libksysguard** (`processcore/`) | MIT; LGPL-2.1-or-later; GPL-2.0-or-later; LGPL-2.0-or-later *(source read, behavior reference only; zero code copied)* | `trellis-machine`: holding a process by a descriptor before the signal, asking first and forcing later (earlyoom); how long programs wait as the measure of a slow machine (systemd-oomd); processes of one program as one line (both monitors). |
| **sos** (`sos/cleaner/parsers/`) and **Cockpit** (`pkg/systemd/service.jsx`) | GPL-2.0-only; LGPL-2.1-or-later *(source read, behavior reference only; zero code copied)* | `trellis-supervisor` `masks`, `services`: which things in a log are personal, finding them inside a word, and names from the system's own list of accounts (sos); from a failed service to the end of its log (Cockpit). |
| **KDE Info Center**, **GNOME Settings** (System Details) and **inxi** | GPL-2.0-or-later; GPL-3.0-or-later *(known behavior only; source not read, zero code copied)* | `trellis-supervisor` `devices`: what describes a computer (model, processor, system, disks, devices), and leaving addresses and serial numbers out. |
| **systemd** (`docs/DESKTOP_ENVIRONMENTS.md`) and **GNOME System Monitor** (`procdialogs.cpp`) | LGPL-2.1-or-later; GPL-2.0-or-later *(source read, behavior reference only; zero code copied)* | Ending a program for the AI (`trellis_supervisor::ending`, `trellis_proto::end_program`): what runs in `session.slice` is essential and never ended (systemd); one card to end and another to force (GNOME). |
| **foot** (`codeberg.org/dnkl/foot`, `selection.c`) and **GTK** (`gtk/gtklabel.c`) | MIT; LGPL-2.1-or-later *(source read, behavior reference only; zero code copied)* | Selecting in the conversation (`chat::selection`): two clicks take the word and three the line, dragging on goes by the same unit, and what the press took stays selected. From foot: a line that is only wrapped is copied as one. |
| **HarfBuzz** manual ("Clusters"), **parley** and **cosmic-text** | MIT; Apache-2.0 OR MIT *(behavior reference only; zero code copied)* | Shaping a stretch of text once and finding all its line breaks from the advances of its clusters. |
| **systemd** `systemd.kill(5)` | LGPL-2.1-or-later *(convention only)* | Ending all processes of a unit with SIGTERM, then SIGKILL after a grace period; applied to process groups. |
| **`prctl(2)`** (`PR_SET_PDEATHSIG`), **`cgroups(7)`** and **POSIX `sh`** | Documentation *(interface only)* | How a provider can end with a `trellis-ai` that was killed outright (`trellis-ai/src/guard.rs`): a waiting shell leads its process group and ends it when its pipe closes. |
| **Speech Dispatcher** (SSIP message priorities, `doc/ssip.texi`) | GFDL documentation *(behavior reference only)* | A new utterance cancels the one being spoken instead of queueing behind it. |

## AI memory (`trellis_ai::memory`, 2026-12-23)

Surveyed per Rule #5; notes are in the `//!` docs of `memory/mod.rs`, `memory/secrets.rs`, `memory/context.rs` and `memory/file.rs`. No code was copied.

| Project / Publication | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **ChatGPT memory** (OpenAI, 2024) | Proprietary *(behavior reference only)* | A visible "memory updated" line and a list the user can review and delete. Not taken: the model deciding what to save. |
| **J. Rehberger**, "ChatGPT: Hacking Memories with Prompt Injection" (May 2024), "SpAIware" (September 2024), Gemini delayed tool invocation (February 2025), `embracethered.com` | Blog posts | The attack memory is built against: content the model reads plants a lasting instruction. Hence no memory tool for the model. |
| **Microsoft Defender Security Research**, "AI Recommendation Poisoning" (2026-02-10, `microsoft.com/security/blog/2026/02/10/ai-recommendation-poisoning/`; MITRE ATLAS AML.T0080) | Blog post | Prefilled "remember ..." prompts the user sends themselves: why pasted and non-panel text is not the user's own words. |
| **MINJA**, Dong et al., "Memory Injection Attacks on LLM Agents via Query-Only Interaction" (arXiv 2503.03704) and **AgentPoison**, Chen et al. (arXiv 2407.12784) | Papers | Memory poisoned through ordinary interaction steers later answers; entries of outside origin are never recalled. |
| **OWASP Top 10 for Agentic Applications 2026**, ASI06 Memory & Context Poisoning | CC-BY-SA-4.0 *(guidance)* | Provenance on every entry, separation of trusted and untrusted memory, user review. |
| **Claude Code** memory files (`CLAUDE.md`) and **Anthropic memory tool** documentation | Documentation *(behavior reference only)* | Memory as plain files the user opens in an editor, given as context and not as system instructions. |
| **Letta / MemGPT** (arXiv 2310.08560) and **mem0** | Apache-2.0 *(behavior reference only; zero code copied)* | Merging a new fact into an older one. Not taken: self-editing memory. |
| **Spotlighting**, Hines et al. (arXiv 2403.14720); **CaMeL**, Debenedetti et al. (arXiv 2503.18813); S. Willison, "The lethal trifecta" (2025) | Papers / blog post | Marking memory as quoted data; putting the rule in code around the model, with labels set by code. |
| **gitleaks**, **TruffleHog**, GitHub token format documentation | MIT; AGPL-3.0 *(behavior reference only; zero code copied)*; documentation | Well-known token prefixes and the keyword-plus-value and random-string checks of the secret detector. As in GitHub push protection, a message with such a thing stops, names the kind, and goes on if the author says so (`chat/outgoing.rs`). |
| **Flatpak** (`xdg-dbus-proxy`, portals) | LGPL-2.1-or-later *(known behavior only; zero code copied)* | `trellis-ai` `outside`: a program behind a boundary talks to a helper outside it over one socket made for it. |
| **openat(2)** / **open(2)** man pages (`O_NOFOLLOW`, `O_DIRECTORY`), `rename(2)`, `flock(2)` | Documentation | Opening the private folder once and working beneath it without following links; write-then-rename. |

## Desktop widgets (`trellis-shell::widgets`, `trellis-rhai-host::{api,widgets,storage}`, 2026-12-23)

Surveyed per Rule #5; notes are in the `//!` docs of `trellis-shell/src/widgets/mod.rs`, `widgets/system.rs` and `trellis-rhai-host/src/widgets/mod.rs`. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **KDE Plasma** (desktop containment and applets) | LGPL-2.0-or-later / GPL-2.0-or-later *(behavior reference only)* | Widgets on the desktop under the windows; a handle with the name and actions only under the pointer; places kept per screen; each applet's own small configuration; removed widgets stay restorable. |
| **eww** (`github.com/elkowar/eww`) | MIT *(behavior reference only; zero code copied)* | Free placement as `bottom`-layer surfaces anchored to one corner with margins. |
| **Übersicht** and **Conky** | GPL-3.0 *(behavior reference only)* | One watched folder of scripts, reloaded on change. Unlike Conky's fixed interval, a script here runs only when what it reads may have changed. |
| **wlr-layer-shell-unstable-v1** (v4 protocol text) | MIT *(public protocol)* | `bottom` for the desktop, `top` for floating widgets, `set_layer` between them, exclusive zone 0 to keep clear of the bar, no keyboard interactivity. |
| **Rhai book** (*Safety and protection*, `on_progress`) | MIT / Apache-2.0 | Operation, size and depth limits, disabled symbols, and ending a script from the progress callback, used for the time limit. |
| **Linux** `proc(5)` and hwmon documentation | Documentation | Processor, memory, load, uptime and temperature readings. |

## Drawer (`trellis-shell::gallery`, 2026-12-24)

Notes are in the `//!` docs of `trellis-shell/src/gallery/mod.rs`. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **KDE Plasma** (widget explorer) | LGPL-2.0-or-later / GPL-2.0-or-later *(behavior reference only)* | A panel at the screen's left edge with a picture of every widget, which also takes a widget in use off the desktop (KDE bug 397235). |
| **Aza Raskin**, *Never Use a Warning When You Mean Undo* (alistapart.com/article/neveruseawarning, 2007) | Article | Deleting takes one click and can be undone for a day, instead of asking first. |

## Resident voice (`trellis-speak`, `chat::sentences`, `chat::resident`, 2026-12-23)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **cadenzia** 0.2 (`crates.io/crates/cadenzia`) | MIT *(dependency)* | The speech engine. Its `examples/live_stream.rs` showed streaming to a player's stdin, and `TextStreamBuffer` waiting for a character after a sentence end. |
| **ONNX Runtime** through **ort** 2.0.0-rc.15 | MIT; MIT OR Apache-2.0 *(dependencies; prebuilt runtime downloaded at build time)* | Runs the model on the CPU. |
| **misaki-rs** (`crates.io/crates/misaki-rs`) | MIT *(dependency of cadenzia)* | Text to phonemes, and the `[word](/IPA/)` marks pronunciation fixes are written as. |
| **Kokoro-82M** (`huggingface.co/hexgrad/Kokoro-82M`) | Apache-2.0 *(model weights; not shipped)* | The voice itself; the user supplies the files. |
| **PipeWire** `pw-cat` (`src/tools/pw-cat.c`) | MIT *(run as a program)* | `--raw … -` plays samples from stdin; it waits for a full buffer, hence silence after the last word. |

## Voice profiles, robot effect and settings window (`trellis-speak`, `trellis-settings`, 2026-12-25)

The effect was written from the papers' descriptions; no code was copied. The voices that come with
Trellis are mixes of Kokoro's own voices. None imitates a real or a fictional person.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **P. Boersma**, *Accurate short-term analysis of the fundamental frequency* (1993) | Paper | Following the pitch by autocorrelation, and the best path through the candidates (`pitch.rs`). |
| **E. Moulines, F. Charpentier**, *Pitch-synchronous waveform processing techniques for text-to-speech synthesis* (1990) | Paper | Taking the melody out by moving single periods, which keeps the voice's size (`effect.rs`). |
| **M. R. Schroeder**, *Natural sounding artificial reverberation* (1962) | Paper | The comb filters behind "metal". |
| **kokoro-onnx** (`github.com/thewh1teagle/kokoro-onnx`) | MIT; model files Apache-2.0 *(downloaded by the user; not shipped)* | The packed model and voices that `trellis-voice-setup --speak` fetches. |
| **GNOME** Human Interface Guidelines, `GSettings` schemas | CC-BY-SA-4.0; LGPL-2.1-or-later *(behavior reference only)* | Changes apply at once and can be undone; name, description, limits and default of a setting in one place. |
| **KDE System Settings**, `KConfigXT` | GPL-2.0-or-later; LGPL-2.0-or-later *(behavior reference only)* | Marking what differs from the default, with a way back for each value. |
| **egui** / **eframe** 0.37 | MIT OR Apache-2.0 *(dependencies)* | Draws the settings window. |

## Status bar icons and tooltips (`trellis-shell::status_icons`, `layer_shell/tooltip.rs`, 2026-12-23)

Surveyed per Rule #5; notes are in the `//!` docs of `status_icons/mod.rs` and `layer_shell/tooltip.rs`. Every shape was drawn for Trellis on its own 16-unit grid; no icon, path data or code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Lucide** (`github.com/lucide-icons/lucide`) | ISC *(visual style only; no path data copied)* | Open line icons with one stroke width and round caps and joins; a leaf, a gauge, a cup and a spark as the subjects. |
| **waybar** (stock `resources/config.jsonc`) | MIT *(behavior reference only; zero code copied)* | An icon beside each number, chosen per level; the power profile and idle inhibitor as icons only, explained by a tooltip. |
| **GNOME `adwaita-icon-theme`** symbolic icons | LGPL-3.0 / CC-BY-SA-3.0 *(convention only; no artwork copied)* | A 16 px one-colour grid tinted by the shell; separate level, charging and plugged-in battery states; dimmed volume waves; a leaf for the power saver. |
| **KDE Plasma** battery and volume applets | GPL-2.0-or-later / LGPL *(behavior reference only)* | Per-level icons and a warning colour for a low battery. |
| **Apple macOS** menu bar | Proprietary *(visual convention only)* | Marks set off from the shape under them by a clear outline; dimming part of a symbol to show a value. |
| **GTK** tooltips | LGPL-2.1-or-later *(behavior reference only)* | A 500 ms delay, then moving between neighbouring items without a new delay. |

## Workshop chats (`trellis-workbench`, 2026-12-24)

| Project / Source | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Flatpak document portal** (`github.com/flatpak/xdg-desktop-portal`) | LGPL-2.1-or-later *(behaviour only)* | A confined program is handed single files by a trusted part instead of a folder. |
| **`proc_pid_mountinfo(5)`** (Linux man-pages), and the folders **Insync**, **Google Drive**, **Dropbox**, **Nextcloud**, **ownCloud**, **Syncthing** and **Seafile** make | Documentation, observed names | Telling a synced folder by its name, by what the program leaves in it, or by its file system (`trellis_proto::synced_folders`). No code used. |
| **`openat2(2)`** (Linux man-pages) | Documentation | `RESOLVE_BENEATH`, `RESOLVE_NO_SYMLINKS`, `RESOLVE_NO_MAGICLINKS` and `RESOLVE_NO_XDEV` keep every file access inside the project folder without comparing paths. |
| **`cap-std`** (`github.com/bytecodealliance/cap-std`) | Apache-2.0 WITH LLVM-exception / Apache-2.0 / MIT *(model only; not used)* | Reaching files only through a directory handle. |
| **util-linux** `unshare(1)`, Linux man-pages `pid_namespaces(7)`, `pidfd_open(2)` | GPL-2.0-or-later *(run as a program)* / documentation | A process namespace around a limited MCP server, so nothing it started outlives it. |
| **systemd** `systemd-run(1)`, `systemd.resource-control(5)` | LGPL-2.1-or-later *(run as a program)* | A transient scope with `CPUQuota`, `MemoryMax` and `TasksMax` around the CAD program. |
| **Moonraker** documentation, *External API* (`github.com/Arksine/moonraker`) | GPL-3.0 *(documentation only)* | The HTTP requests Trellis sends to a 3D printer and what their answers mean (`printers::moonraker`). |
| **Klipper** documentation (`github.com/Klipper3d/klipper`) | GPL-3.0 *(documentation and behaviour only)* | The states of a printer, how a line of G-code is split, and what each command does (`printers::gcode`, `printers::known`). |
| **OrcaSlicer** 2.5.4 (`github.com/OrcaSlicer/OrcaSlicer`) | AGPL-3.0 *(run as a program; nothing copied)* | Which commands a slicer writes for a Klipper printer, looked at in a file it made from its own profiles (`printers::known`). |
| **`zeroize`** (`github.com/RustCrypto/utils`) | MIT / Apache-2.0 *(dependency)* | Clears the memory of a printer's key (`printers::config`, `printers::wire`, `printers::http`). |
| **`mcp-3d-printer-server`** (npm) | GPL-2.0 *(read; not used)* | What to do differently: there the model passes host and key in every call. |
| **RFC 9112**; **`httparse`** (`github.com/seanmonstar/httparse`) | Standard; MIT / Apache-2.0 *(dependency)* | One HTTP/1.1 exchange over a given connection (`printers::http`). |
| **`diff`** (textbook longest common subsequence) | Algorithm | Which lines a new version of a file adds and removes, for the card. |

## Push to talk (`chat::listen`, 2026-12-23)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **whisper.cpp** 1.9 (`github.com/ggml-org/whisper.cpp`) | MIT *(run as a program)* | `whisper-cli -f -` reads a WAV from stdin; its options, model files and published CPU benchmarks (issue 89); how `ggml-vulkan` picks devices, to keep it off the GPU. |
| **Whisper** (OpenAI; `ggml` conversions at `huggingface.co/ggerganov/whisper.cpp`) | MIT *(model weights; downloaded by the user)* | The recognition models. |
| **xdotool** (`github.com/jordansissel/xdotool`) | BSD-3-Clause *(behaviour only)* | `--clearmodifiers`: keys still held from a shortcut change what follows; hence nothing is approved until the chord to talk is up (`chat::hold`). |
| **OpenSSH** (`ssh(1)`) | BSD-style *(behaviour only)* | Reads its settings for each connection and stops at a mistake instead of leaving lines out; hence `chat::settings` reads for each question and allows nothing from a bad file. |
| `unix(7)`, `prctl(2)`, `sudoers(5)` `secure_path` | Manual pages | Who sent a datagram (`SCM_CREDENTIALS`), children that end with their parent, no core dump while the panel holds sound, and looking for programs only in system folders. |
| **PipeWire** `pw-record` | MIT *(run as a program)* | Raw samples on stdout, ended with SIGTERM. |
| Rabiner & Sambur, "An algorithm for determining the endpoints of isolated utterances" (1975) | Paper | Finding speech by loudness against a noise floor taken from the recording itself. |
| Koenecke et al., "Careless Whisper" (2024); Barański et al., "Investigation of Whisper ASR Hallucinations Induced by Non-Speech Audio" (2025) | Papers | Which phrases Whisper makes up from silence. |
| **Mumble**, Discord, TeamSpeak | BSD-3-Clause; proprietary *(behaviour only)* | Recording can go on briefly after the push-to-talk key is released; not adopted: here releasing closes the microphone. |

## Cheap redraws (`trellis-comp`: `perf_stats`, `wayland_headless::{shm_store, buffer_ingest, frame_pacing}`, `gles_composite::shm_upload`, `wayland_drm::wake`, 2026-12-23)

Surveyed per Rule #5; notes are in the `//!` docs of the modules named. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **niri** and **cosmic-comp** (Tracy spans behind a cargo feature), **Mutter** (sysprof marks), **`KWin`** ("Show Paint") | GPL-3.0; GPL-2.0-or-later *(behavior reference only; zero code copied)* | Mature compositors measure their commit and render paths; Trellis keeps plain counters (`TRELLIS_PERF_LOG`) that a headless test can assert on. |
| **Smithay 0.7** (`backend::renderer::utils::wayland`, `gles::import_shm_buffer`, `ImportMem::update_memory`) | MIT *(API used; behavior reference; zero code copied)* | Client damage is drained on every commit and limits what is copied and uploaded; no damage, or a new buffer size, means everything. One texture per surface, updated with `glTexSubImage2D`. |
| **wlroots** (`types/wlr_compositor.c`) and **Weston** (`gl-renderer.c`, `gl_renderer_flush_damage`) | MIT *(behavior reference only; zero code copied)* | Damage is clipped to the buffer before use; a size, scale or transform change damages everything; rows are uploaded with `GL_UNPACK_ROW_LENGTH`. |
| **wlroots** (`types/seat/wlr_seat_pointer.c`: `wlr_seat_pointer_send_motion`) | MIT *(behavior reference only; zero code copied)* | A client hears of a pointer motion only if the place on its surface changed. |
| **sway** (`desktop/xdg_shell.c`) and **Hyprland** | MIT, BSD-3-Clause *(behavior reference only; zero code copied)* | A window that never draws moves no other window. Trellis lays it out at once, but tells its neighbours only when it draws (`wayland_headless::newcomer`), after a second at most; until then it has no tab in its group either (`tab_strip`). |
| **Anvil** (Smithay's example compositor, `anvil/src/udev.rs`, `src/state.rs`) and **calloop 0.14** (`generic`, `ping`, `LoopHandle::{disable, enable}`) | MIT *(behavior reference and API use; zero code copied)* | No repaint timer: the Wayland display's poll descriptor is an event source, and the loop sleeps until a client, input, a page flip or a deadline needs it. |
| **niri** (`src/niri.rs`) and **sway / wlroots** (`wl_event_loop`) | GPL-3.0; MIT *(behavior reference only; zero code copied)* | Redraws and client dispatch are driven by events; timers exist only for deadlines. |
| **Smithay 0.7** (`desktop::utils::send_frames_surface_tree`), **Anvil** (`post_repaint`) and **niri** (`send_frame_callbacks`) | MIT; MIT; GPL-3.0 *(API used; behavior reference only; zero code copied)* | Frame callbacks go to what is on screen after every frame, and to everything else about once a second, so hidden clients neither drive rendering nor stall. |
| **wlroots** (`types/scene/wlr_scene.c`: `scene_node_update`, `scene_damage_outputs`) | MIT *(behavior reference only; zero code copied)* | What changes damages the place it had and the place it has, and nothing else is painted. Trellis does this inside a widget, mark by mark (`trellis-shell::widgets::picture`, 2026-12-31). |
| **Smithay 0.7** (`backend::renderer::damage::OutputDamageTracker`) | MIT *(behavior reference only; zero code copied)* | A frame is compared with the last one, element by element; only what differs is painted, older buffers also get what they missed, and no difference means no frame (`gles_composite::repaint`, 2027-01-01). |
| **wlroots** (`types/scene/wlr_scene.c`: `scene_node_opaque_region`, `wlr_scene_buffer_send_frame_done`) | MIT *(behavior reference only; zero code copied)* | A surface behind an opaque one has no visible region and is not told to draw its next frame. The bar and the widgets rest until they are (`wayland_headless::behind`, `trellis-shell::seen`, 2027-01-01). |
| **wlroots** (`types/wlr_damage_ring.c`) | MIT *(behavior reference only; zero code copied)* | Each buffer that takes its turn is given the damage it missed, an unknown one everything, and a long list of places is joined into fewer. |

## Power button and power menu (`trellis-comp`: `power_button`, `power_key_lock`, `logind`, `power_losses`; `trellis-shell::power_menu`, 2026-12-24)

Surveyed per Rule #5; notes are in the `//!` docs of the modules named. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **systemd** (`logind-button.c`, `logind-action.c`, `logind-inhibit.c`, `logind-dbus.c`; `logind.conf(5)`, `org.freedesktop.login1(5)`) | LGPL-2.1-or-later *(behavior reference only; zero code copied)* | The `handle-power-key` block lock as a file descriptor, which locks count for whom, and calls that neither ask for a password nor override another program's lock. |
| **KDE `PowerDevil`** | GPL-2.0-or-later *(behavior reference only)* | Holding `handle-power-key` for the length of the session instead of changing `logind.conf`. |
| **`org.freedesktop.login1(5)`** (`SetLockedHint`, `session/auto`), **GNOME Shell** (`js/ui/screenShield.js`) and **KDE `kscreenlocker`** | LGPL-2.1-or-later / GPL-2.0-or-later *(public D-Bus API; behavior reference only, zero code copied)* | Telling logind whether the session is locked, from the lock screen's real state: `crates/trellis-comp/src/locked_hint.rs`. |
| **`bemenu`** | GPL-3.0-or-later / LGPL-3.0-or-later *(run by the launcher; only its look is followed)* | The menu's layout and colors, as Trellis themes the launcher. |
| **shpool** (`SHPOOL_SESSION_NAME`) | Apache-2.0 *(run as a program)* | Finding the programs inside a kept terminal by the session name in their environment. |
| **shpool** (`--config-file`, `forward_env`) | Apache-2.0 *(run as a program)* | How its settings files are combined and which variables a new shell gets, for Trellis' own file (`shpool_config`). |
| **wlr-layer-shell-unstable-v1** | MIT *(public protocol)* | An `overlay` surface with the exclusive keyboard, above fullscreen windows. |

## Opening documents for the AI (`trellis-comp`, 2026-12-25)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **MIME Applications Associations** and **Desktop Entry Specification** (freedesktop.org) | *(public specifications)* | Finding the default application in `mimeapps.list` and `mimeinfo.cache`, and giving it the file through `%f`/`%u`. |
| **`xdg-desktop-portal`** (`OpenURI.OpenFile`) | LGPL-2.1-or-later *(public D-Bus API; behavior reference only, zero code copied)* | Deciding about an open file rather than about a path. |
| **ECMA-376 Part 2**, **OASIS ODF 1.3 Part 2** and **APPNOTE.TXT** (ZIP) | *(public specifications)* | Reading an office file's list of parts to find macros. |
| **oletools** (`olevba`) | BSD-2-Clause *(behavior reference only; zero code copied)* | Which parts of an office file mean active content. |
| **\[MS-CFB\]** and **\[MS-OVBA\]** | *(public specifications)* | Finding the names macros are kept under in old office files. |
| **CommonMark 0.31** and the **WHATWG URL Standard** | *(public specifications)* | What a preview may read as the address of a picture. |
| **foot(1)**, **kitty(1)**, the **Dolphin** handbook and **Gwenview**'s options | MIT / GPL-3.0-only / GPL-2.0-or-later *(run as programs; documentation only, zero code copied)* | Which options only change the folder or the window: `crates/trellis-proto/src/known_apps.rs`. |
| **CWE-88** (argument injection) | *(public reference)* | A list of allowed options instead of forbidden ones; paths that cannot be taken for options. |
| **VS Code** (Workspace Trust) and **Zed** (worktree trust) | MIT / GPL-3.0-or-later *(documented behavior only; zero code copied)* | Treating a project's source files as something an editor may run. |

## Fullscreen windows (`trellis-comp`: `workspace::fullscreen`, `wayland_headless::fullscreen`, 2026-12-25)

Surveyed per Rule #5; notes are in the `//!` docs of the two modules. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **`dwl`** (`dwl.c`: `mapnotify`, `focustop`, `setfullscreen`) | GPL-3.0 *(behavior reference only; zero code copied)* | A new window ends fullscreen; windows belonging to the fullscreen one stay above it; the old geometry is kept; black behind the window; X11 clients may set the state before mapping. |
| **sway** (`sway/tree/view.c`, `sway/commands/focus.c`, `sway/input/seat.c`) | MIT *(behavior reference only; zero code copied)* | Focusing a window hidden by a fullscreen one ends fullscreen first. |
| **`KWin`** (`src/window.cpp` `isActiveFullScreen`, `src/layers.cpp`) | GPL-2.0-or-later *(behavior reference only; zero code copied)* | Only the active window may cover everything else. |
| **niri** (`src/niri.rs`, `src/layout/scrolling.rs`) | GPL-3.0-or-later *(behavior reference only; zero code copied)* | The `top` layer goes below a fullscreen window, `overlay` stays above. |
| **xdg-shell**, **EWMH** (`_NET_WM_STATE_FULLSCREEN`) and **wlr-layer-shell-unstable-v1** | MIT / public specifications | Every request is answered with a configure; a smaller client is centred on black; states and layers. |

## Moving and resizing with the mouse (`trellis-pointer`; `trellis-comp`: `wayland_headless::pointer_drag`, `cursor`, 2026-12-25)

Surveyed per Rule #5; notes are in the `//!` docs of the modules. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Anvil** (Smithay's example, `shell/grabs.rs`) | MIT *(behavior reference only; zero code copied)* | The `resizing` state, and moving a window resized from the left or top only with the commit of the acknowledged size. |
| **sway** (`seatop_move_floating.c`, `seatop_resize_floating.c`, `seatop_move_tiling.c`) | MIT *(behavior reference only; zero code copied)* | Computing from the values at the start, limits before positions, no pointer focus meanwhile, swapping tiles, client requests only for floating windows. |
| **`dwl`** (`dwl.c`: `moveresize`, `motionnotify`) | GPL-3.0 *(behavior reference only; zero code copied)* | No dragging of fullscreen windows; snapping to the usable area. |
| **sway** and **i3** (default key bindings) | MIT / BSD-3-Clause *(behavior reference only; zero code copied)* | `Super+Shift+Space` floats a window and puts it back. |
| **xdg-shell** and **EWMH** (`_NET_WM_MOVERESIZE`) | MIT / public specifications | Requests bound to the press that caused them; the edges' numbers. |
| **freedesktop.org cursor naming specification**, CSS cursor names | *(public specifications)* | What each pointer image means. The images are our own. |

## Primary selection (`trellis-comp`: `wayland_headless::selections`, 2026-12-25)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **primary-selection-unstable-v1**, **ICCCM** (`PRIMARY`) | MIT / public specifications | The selection pasted with the middle button, and who may read it when. |
| **Smithay 0.7** and **Anvil** | MIT *(API used; behavior reference only)* | Both selections wired alike, `XWayland` included. |

## Holding the pointer (`trellis-pointer::region`; `trellis-comp`: `wayland_headless::{pointer_constraint, client_cursor}`, 2026-12-25)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **pointer-constraints-unstable-v1**, **relative-pointer-unstable-v1** | MIT *(public protocols)* | Locking and confining, regions within the input region, position hints, unaccelerated motion. |
| **sway** (`sway/input/cursor.c`) and **wlroots** (`wlr_region_confine`) | MIT *(behavior reference only; zero code copied)* | The pointer slides along the border and goes to the hint afterwards; relative motion from absolute devices too. |
| **cosmic-comp** | GPL-3.0 *(behavior reference only; zero code copied)* | Keyboard focus is needed as well; no jump to the hint when the pointer had to leave. |
| **Smithay 0.7** | MIT *(API used)* | Both protocols. |

## Asking for the focus and pointer shapes (`trellis-comp`: `wayland_headless::{activation, client_cursor}`, `cursor`, 2026-12-25)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **xdg-activation-v1**, **cursor-shape-v1** | MIT *(public protocols)* | Tokens with the serial of a user action; shapes by their CSS names. |
| **sway** (`sway/xdg_activation_v1.c`) | MIT *(behavior reference only; zero code copied)* | Marking a window as urgent instead of focusing it. |
| **niri** and **cosmic-comp** | GPL-3.0 *(behavior reference only; zero code copied)* | A token without a serial means urgency at most; the serial has to be recent. |
| **Smithay 0.7** | MIT *(API used)* | Both protocols. |

## Web lookups (`trellis-web`, `trellis-supervisor`'s `web`, `trellis-ai`'s `search_worker`, 2026-12-25)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Claude Code** (`WebSearch`, `CLAUDE_CODE_MAX_WEB_SEARCHES_PER_SESSION`, `--output-format stream-json`) | Proprietary *(used as an external program)* | The search of the `claude` provider, in a run that has no other tool; where the words, pages and counts are in its output. |
| **curl** (`--resolve`, `--proto`, `--max-redirs`, `--path-as-is`, `--disable`) | curl license *(used as an external program)* | Fetching from exactly the address that was checked. |
| **OWASP Server-Side Request Forgery Prevention Cheat Sheet** | CC-BY-SA-4.0 *(ideas only)* | Checking the resolved address, connecting to that one, and checking again after each redirect. |
| **"The lethal trifecta"** (S. Willison) and **CaMeL** (Debenedetti et al., 2025) | *(published articles)* | Private data, untrusted text and a way out never meet: the search words come from a path the model has no part in. |
| **RFC 3986**, **RFC 9110**, **RFC 9112**, IANA special-purpose address registries and special-use domain names | *(public specifications)* | Which addresses are accepted, how redirects and response heads are read, which networks are not public. |
| **WHATWG HTML Standard** §13.2 | CC-BY-4.0 *(behavior reference only)* | Comments, raw text elements and character references when a page is turned into text. |
| **Landlock** (`LANDLOCK_ACCESS_NET_CONNECT_TCP`) and **seccomp-bpf** | *(kernel interfaces)* | A sandbox that may connect to one TCP port and has no other kind of socket. |

## Conversations that end by themselves (`trellis-proto`: `ai_conversation`, `trellis-ai`: `conversations`, `trellis-shell`: `chat::thread`, 2026-12-25)

Surveyed per Rule #5; notes are in the `//!` docs of `ai_conversation`. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Home Assistant** (`homeassistant/helpers/chat_session.py`) | Apache-2.0 *(behavior reference only; zero code copied)* | A conversation ends after a fixed idle time (five minutes there) and never while it is in use. It is dropped without a word there; Trellis says so first and keeps the last one for a day. |
| **Claude Code CLI reference** (`--continue`) | Documentation *(behavior reference only)* | Going on with the last conversation is one short option. |

## Talking to the AI without its window (`chat::quiet`, `ai_workflow_config`)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Android** "Do Not Disturb" modes and **iOS** "Focus" | Proprietary *(behavior reference only)* | One name stands for a set of answers to "may this interrupt me, and how", and a single answer can be changed. The microphone indicator is not among them. |
| **Mumble** (push to talk) | BSD-3-Clause *(behavior reference only; zero code copied)* | Talking needs no focus and no window; a small sign shows that the microphone is open. |

---

## Lines in the terminal (`trellis_ai::terminal`, 2026-12-25)

No code was copied.

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **`unicode-width`** (`github.com/unicode-rs/unicode-width`) | MIT OR Apache-2.0 *(dependency)* | How many columns a word takes, emoji sequences and combining accents included. |
| **`terminal_size`** (`github.com/eminence/terminal-size`), through `clap`'s `wrap_help` | MIT OR Apache-2.0 *(dependency)* | `clap` wraps the `--help` texts of `trellis-ai` to the terminal. |
| **`textwrap`** (`github.com/mgeisler/textwrap`) | MIT *(evaluated, not used)* | Wraps a complete text. A reply arrives in pieces, and code spans, code blocks and tables must stay whole, which would have to be built around it. |
| **CommonMark 0.31** | CC-BY-SA 4.0 *(public documentation)* | What a fenced or indented code block, a code span and a list item is. |

---

## Architectural Inspirations & References (Clipboard keeper: `trellis-clip`)

Read 2026-12-30 from the upstream sources before writing `crates/trellis-clip`, the clipboard list (`clipboard_list` in `trellis-shell` and `trellis-comp`) and `crates/trellis-comp/src/wayland_headless/clipboard_keeper.rs`. No code was copied.

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Klipper** (KDE `plasma-workspace` `139ed4b`, `klipper/systemclipboard.cpp`, `klipper/historymodel.cpp`) | GPL-2.0-or-later *(behaviour reference only; zero code copied)* | The model: every copy is read when it is made, so it is still there when its program closes; the newest entry is put back when the clipboard goes empty, with a type of its own so that Klipper knows its own offer (`application/x-kde-onlyReplaceEmpty`; ours is `application/x-trellis-clip-kept`); a copy whose `x-kde-passwordManagerHint` is `secret` never enters the history. Different here: pictures are kept by default within a size limit, no read can block, and nothing is saved on disk. |
| **Klipper**, its popup and its two actions that cycle (same commit) | GPL-2.0-or-later *(behaviour reference only; zero code copied)* | `Meta+V` opens the list at the pointer, newest on top; typing searches, `Delete` drops one; pictures small, files by name; stepping through the history without a window. Different here: both are one key, as in `Super+Tab`, and the clipboard changes when `Super` is let go. |
| **`KWin`**, **sway**/wlroots, **niri** (who may use data control) | GPL-2.0-or-later / MIT / GPL-3.0-or-later *(behaviour reference only)* | All three offer data control to every program outside a sandbox. Trellis offers it only to the keeper that its session starts, on a connection handed over through a private socket pair. |
| **wl-clipboard** (`github.com/bugaevc/wl-clipboard` `5ec4f89`) | GPL-3.0-or-later *(behaviour reference only; used as a test client, not linked)* | `wl-copy` serves pastes until another copy replaces it, and `wl-paste --watch` follows the clipboard through data control: pipes are the whole transport, and a sender must expect readers that go away. |
| **cliphist** (`github.com/sentriz/cliphist` `9dc71f4`) | GPL-3.0 *(behaviour reference only)* | A history fed by `wl-paste --watch`, kept in a database on disk, one type per entry, with a size limit per entry; one shortened line per entry for a menu program. Trellis shows spaces and line ends in that line, keeps several types per entry and nothing on disk. |
| **Smithay** 0.7 (`wayland/selection/ext_data_control`) | MIT *(dependency)* | The server side of the protocol, with a filter per client. Its sources are only checked for a dead owner when the focus changes; Trellis looks again whenever a client disconnects. |
| **ext-data-control-v1** (wayland-protocols, staging) | MIT *(public protocol)* | The standard way to read and set the selection without the keyboard. |
| **`zeroize`** (`github.com/RustCrypto/utils`) | MIT OR Apache-2.0 *(dependency, already in the tree)* | Overwrites kept content when it is dropped. |
| **Mutter** (clients it starts itself, `WAYLAND_SOCKET`; see also the row on `trellis-sandbox`) | GPL-2.0-or-later *(behaviour reference only)* | A helper is known by the connected socket it was started with, not by its name or path. Here the socket pair carries connections instead of being one, because the keeper lives longer than the compositor. |

---

## Window keys: focus and swap by direction, `Super+Tab`, new-window placement (`trellis-comp`: `direction`, `hold_cycle`, `window_keys`, `workspace::window_keys`, `wayland_headless::window_keys`, 2026-12-30)

Surveyed per Rule #0; notes are in the `//!` docs of the modules. One function was ported from
Hyprland, with its notice below; nothing else was copied.

| Project / Specification | Upstream License | What Trellis Took |
| :--- | :--- | :--- |
| **Hyprland** (`src/helpers/math/Direction.cpp`: `adjacentEdgeLength`, `isAdjacent`) | BSD-3-Clause *(code ported to Rust; notice below)* | `direction::adjacent_edge_length`: two boxes are neighbours on a side when their edges touch there and overlap along it; how far they may sink into each other. Changed: a layout gap between the edges is allowed for. |
| **Hyprland** (`src/desktop/state/WindowQuery.cpp` `inDirection`, `src/state/MonitorQueryCore.cpp`, `src/layout/algorithm/tiled/master/MasterAlgorithm.cpp`, `src/actions/Actions.cpp`) | BSD-3-Clause *(behavior reference; zero code copied)* | Among the neighbours on a side, the window used last; floating windows by the angle to their middles; the monitor with the longest shared edge; a swap over the edge sends the window to that monitor; the second window comes up when the master is asked to become master; `new_status`, `new_on_top`, `new_on_active` for new windows; one press of "last window" goes one step back in the history. |
| **Awesome** (`awesomerc.lua`, `lib/awful/client.lua`, `lib/awful/client/urgent.lua`, `lib/gears/geometry.lua`) | GPL-2.0-or-later *(behavior reference only; zero code copied)* | The keys: `Mod+Tab` for the window before, `Mod+Shift+J`/`K` to swap with the next and previous, `Mod+Ctrl+Return` for the master, `Mod+O` for the next screen, `Mod+U` for the urgent window; swapping around the ends; the tags viewed before. Its direction rule (nearest corner) was not followed. |
| **`KWin`** (`src/tabbox/tabbox.cpp`, `src/tabbox/tabboxconfig.h`) | GPL-2.0-or-later *(behavior reference only; zero code copied)* | `Super+Tab` held: most recently used first, the windows of the current desktop on all screens, taken when the modifier is no longer held whatever else is, `Escape` gives up, `Shift` goes backwards; the windows passed do not count as used. |
| **sway** (`sway/commands/focus.c`, `sway/tree/output.c`) | MIT *(behavior reference only; zero code copied)* | An arrow at the edge goes on to the output on that side; wrapping inside a stack of tabs; a window behind a fullscreen one may be focused by key. |
| **`dwm`** / **`dwl`** (`zoom`, as their manuals describe it) | MIT / GPL-3.0 *(behavior reference only; zero code copied)* | Making a window the master moves it to the front and the others keep their order. |
| **niri** (`resources/default-config.kdl`) | GPL-3.0-or-later *(behavior reference only; zero code copied)* | `Mod` + arrow keys move the focus, as in sway's default configuration (`config.in`: `$mod+Left` focuses, `$mod+Shift+Left` moves). |

Notice for the code ported from Hyprland:

```text
BSD 3-Clause License

Copyright (c) 2022-2026, vaxerski
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

---

## Show desktop (`trellis-comp`: `workspace::show_desktop`, `hold_gesture`, 2026-12-30)

No code was copied; the GPL projects were read for behaviour only.

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **KWin** (`src/workspace.cpp` `setShowingDesktop`, `src/window.cpp` `setHiddenByShowDesktop`, `src/activation.cpp` `activateWindow`) | GPL-2.0-or-later *(behaviour only)* | What ends it: a new window, an activated window and a change of desktop bring the windows back, a menu or tooltip does not; the focus returns to the window that had it; docks stay. Followed. KWin keeps one state for the whole session; Trellis keeps one per output. |
| **KWin** (`src/tabbox/tabbox.cpp`: `navigatingThroughWindows`, `areModKeysDepressed`, `modifiersReleased`) | GPL-2.0-or-later *(behaviour only)* | A held shortcut: further presses walk on while the modifiers stay down, and what is on screen when they are let go stays; a press after that is a new one. Followed for `Super+Ctrl+D`. KWin ends the hold when none of the shortcut's modifiers is down; Trellis ends it with the first that goes up. |
| **Mutter** (`src/core/meta-workspace-manager.c` `meta_workspace_manager_show_desktop`; `src/core/window.c` `meta_window_showing_on_its_workspace`, `maybe_leave_show_desktop_mode`) | GPL-2.0-or-later *(behaviour only)* | State per workspace; windows are shown or hidden by one test of "showing on its workspace". The one test is followed (`is_window_visible_on`). Leaving the state by raising one window minimises the others there; not followed, because Trellis has no minimised windows. |
| **Awesome** (`lib/awful/tag.lua`, `awful.tag.viewnone`) | GPL-2.0-or-later *(behaviour only)* | Showing the desktop is selecting no tag on one screen, and viewing a tag ends it. The model followed most closely: a view of the output, with the selected tags kept beside it instead of in a history. |
| **Hyprland**, **sway**, **niri** | BSD-3-Clause, MIT, GPL-3.0-or-later *(read, nothing to follow)* | None has it: an empty workspace, the scratchpad or a special workspace stand in. They confirmed that a tiling compositor should do it by changing what is in view, not by a state per window. |
| **EWMH** `_NET_SHOWING_DESKTOP`, **KDE** `org_kde_plasma_window_management.show_desktop` | *(specifications)* | The only published ways for a client to ask for it or learn of it. Not offered: X11 programs do not need it under a Wayland compositor, and the KDE protocol belongs to Plasma's shell. `wm.outputs[].show_desktop` in the state graph tells Trellis' own programs. |

## Tiling layouts (`trellis-layout`; `trellis-comp`: `workspace::layouts`, 2026-12-30)

How others do it was read from their source on 2026-12-30 and written down as rules in our own
words (the notes are in the `//!` docs of `trellis-layout` and of each layout). The crate was
built from those rules. No code was copied, and no GPL source was opened while it was written.

| Project | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Awesome** (`lib/awful/layout/init.lua`, `suit/tile.lua`, `tag.lua`) | GPL-2.0-or-later *(behavior only; zero code copied)* | A layout is a function from the windows and an area to rectangles and knows nothing about gaps: the host shrinks the area first and every rectangle afterwards. A layout that fails changes nothing. Each tag has its own layout, master share, master count and column count; the others are spread over columns in order, and room that is not needed can be kept free. |
| **Hyprland** (`src/layout/algorithm/`, `src/config/lua/layout/`) | BSD-3-Clause *(behavior reference only; zero code copied)* | A layout is registered under a name and gets helpers that cut rectangles; an answer that cannot be used falls back to a built-in layout; a workspace rule names the layout a workspace starts in; layouts take messages. |
| **`dwm`** / **`dwl`** | MIT / GPL-3.0-only *(behavior only; zero code copied)* | Master and stack, monocle with the focused window on top, and the symbols `[]=`, `[M]`, `><>`. |
| **Awesome** (documented behaviour of `awful.layout.suit`: `tile.*`, `fair`, `spiral`, `corner`, `magnifier`, `max`) | GPL-2.0-or-later *(behavior only; zero code copied, source not opened while building)* | The family of layouts: tile on four sides named after the side of the others, the fair grids, dwindle and spiral, the four corners, magnifier, max and max over the whole screen; column count, the fill policy and a master count of zero. |
| **Hyprland** (master layout `orientation = center`; the example layout `columns`) | BSD-3-Clause *(behavior reference only; zero code copied)* | `center`: the master in the middle with the others alternating to both sides, and `tile` below a least number of others. `columns` and `rows`. |
| **Awesome** (`awful.widget.layoutbox` as set up in `awesomerc.lua`, `lib/awful/widget/layoutlist.lua`) | GPL-2.0-or-later *(behavior only; zero code copied)* | The layout's picture in the bar is a button: the wheel goes to the previous (up) or next (down) layout, and a list shows every layout with picture and name and marks the active one. Different here: a left click opens the list instead of stepping on, the right button does nothing, and the list shows shortcuts. |
| **Awesome** and **Hyprland** (`hl.layout.register`), for `trellis-layout-script` | GPL-2.0-or-later / BSD-3-Clause *(behavior only; zero code copied)* | A user adds a layout as a function in a file. From Hyprland: helpers to cut rectangles and a time limit. Different here: a folder with one file for each layout, a trial before it is offered, and a memory for each workspace that the window manager keeps, not the script. |
| **sway** (`sway/tree/arrange.c`) | MIT *(read for comparison; nothing used)* | Gaps shrink before tiles vanish: noted for the later step on sizes that do not fit. |

---

## The table of shortcuts and its window (`trellis-comp`: `key_table`, `wayland_headless::key_sheet`; `trellis-shell`: `key_sheet`, 2026-12-30)

No code was copied.

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **Awesome** (`lib/awful/hotkeys_popup/widget.lua`, `awful.key`) | GPL-2.0-or-later *(behaviour only)* | The model followed: a shortcut is declared with its group and description, and the window is made from the shortcuts in effect. `Super+S` opens it, groups are in columns, a long group goes on in the next column, shortcuts with one description share an entry, one without a description is left out, a click closes it, and another shortcut closes it and runs. Different here: it scrolls instead of turning pages, and typing filters. |
| **Awesome** (`lib/awful/client.lua`: `run_or_raise`; `lib/awful/spawn.lua`: `raise_or_spawn`) and **GNOME Shell** (`src/shell-app.c`: `shell_app_activate_full`; `js/ui/windowManager.js`) | GPL-2.0-or-later *(source read, behaviour only; zero code copied)* | Shortcuts for programs (`trellis_comp::app_keys`). From Awesome: the search begins after the window in front, so the same key goes through all windows of the program, and the window's tag comes into view. From GNOME: a program that is starting is left alone, and a running one shows the window used last. Ours: terminals always open a new window. |

## Windows that do not fit their tile, and gaps (`trellis-layout`: `host`, `geometry::shares_within`, 2026-12-31)

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **CSS Flexible Box Layout** (W3C, section 9.7 "Resolving Flexible Lengths") | W3C specification | The rule for sharing a length among pieces with least and greatest lengths: those off by more in all are settled first, then the rest is shared again. Written from the description. |
| **niri** | GPL-3.0-or-later *(behaviour only; zero code copied)* | A window with a greatest size stays tiled, and the others get the rest. |
| **sway** (`sway/tree/arrange.c`, `sway/tree/view.c`) | MIT *(behaviour only; zero code copied)* | A window smaller than its tile stands in the middle; gaps give way before a tile is smaller than 100 x 60. |
| **Hyprland** (`MasterAlgorithm.cpp`, `DwindleAlgorithm.cpp`) | BSD-3-Clause *(read, not followed)* | A window whose greatest size is below its tile is made floating. It would leave the user's order. |
| **sway** (`sway/input/seatop_move_tiling.c`) | MIT *(behaviour only; zero code copied)* | A dragged tile is lifted after 9 pixels, and a rectangle shows where it goes. Here the tiles change places at once, as before, and the outline marks the place. |
| **Hyprland** (`MasterAlgorithm.cpp`, `DwindleAlgorithm.cpp`: `resizeTarget`) | BSD-3-Clause *(behaviour only; zero code copied)* | The keys move a border the way their arrow points. Until 2026-12-31 they made a tile larger or smaller, as in i3 and sway. |

## Groups of windows in one tile (`trellis-comp`: `workspace::groups`, 2026-12-31)

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **Hyprland** (`desktop/view/Group.cpp`, `layout/target/WindowGroupTarget.cpp`) | BSD-3-Clause *(behaviour only; zero code copied)* | A group is one entry of the layout; `Super+G`; new windows join after the current one; fullscreen goes on to the tab that is shown; the tab before a closed one is next; another tab is put in its place at once, not moved there. Not followed: groups of one that stay, and a tile with the limits of the current tab alone. |
| **sway** (`sway/tree/arrange.c`) | MIT *(behaviour only; zero code copied)* | Tabbed containers: all children have the same rectangle. |
| **Hyprland** (`render/decorations/CHyprGroupBarDecoration.cpp`) | BSD-3-Clause *(behaviour only; zero code copied)* | The strip above the window: equal tabs, titles cut to fit, a click shows one, the middle button closes it when let go there, the wheel goes through them; a tab dragged off it leaves the group and goes on under the pointer, and a window dropped on it goes between the two nearest tabs, a floating one and a whole group too. Not followed: there tabs are dragged with a key held, here without; there the wheel goes round, here it stops at the ends. |
| Web browsers | – | Page Up and Page Down go through the tabs, as with Ctrl there; a tab is dragged without a key, along the strip or off it. |

## Low battery (`trellis-comp`: `low_battery`, `notice_board`, 2026-12-31)

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **KDE `PowerDevil`** (`daemon/powerdevilcore.cpp`, `PowerDevilGlobalSettings.kcfg`) | GPL-2.0-or-later *(behaviour only; zero code copied)* | The model followed: a warning that stays and keeps its percentage up to date, closed by the plug; at 5 % a message with "Hibernate Now" and "Cancel" and 60 seconds; a word that the computer stays on if the plug came in time; both charges and the action are settings. |
| **GNOME `gsd-power`** (`plugins/power/gsd-power-manager.c`) | GPL-2.0-or-later *(behaviour only; zero code copied)* | Read and compared: three steps, 20 seconds before the last one, and a sound that repeats. Not followed, a minute and no sound are calmer. |
| **UPower** (`etc/UPower.conf`) | GPL-2.0-or-later *(behaviour only)* | Acts at 2 % by itself and stays as the last resort. |
| **Desktop Notifications Specification** (freedesktop.org) | specification | `Notify` with `replaces_id`, `CloseNotification`, `ActionInvoked`, `NotificationClosed`. |

## Watchdogs (`trellis-watch`, 2027-01-01)

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **systemd** (`sd_notify(3)`, `sd_watchdog_enabled(3)`, `systemd.service(5)`) | documentation | The protocol: `WATCHDOG=1` to `$NOTIFY_SOCKET`, at half of `$WATCHDOG_USEC`, only if `$WATCHDOG_PID` is this process. |
| **KWin** (`src/watchdog.cpp`) | GPL-2.0-or-later *(behaviour only; zero code copied)* | Read and compared: a timer in the main loop sends the sign at half the time. Followed; for the supervisor its state has to be readable too. |
| **KWin** (`src/helpers/wayland_wrapper/kwin_wrapper.cpp`) | GPL-2.0-or-later *(behaviour only; zero code copied)* | Read: the wrapper ends a compositor that hangs when systemd's watchdog says so, and starts it again on the same socket. Followed, but Trellis' wrapper does the waiting too, since the login screen starts it and not systemd. |
| **KWin** (`src/utils/realtime.cpp`) | GPL-2.0-or-later *(behaviour only; zero code copied)* | Read: the compositor's thread runs as `SCHED_RR` at the lowest priority, reset on fork. Followed. |
| **sway** (`sway/realtime.c`) | MIT *(behaviour only; zero code copied)* | Read and compared: the same priority, given back in a fork handler. Trellis uses the kernel's flag as KWin does, which covers every way to start a program. |
| **Hyprland** (`src/debug/Overlay.cpp`) | BSD-3-Clause *(behaviour only; zero code copied)* | Read and compared: average and spread of the time per frame, per render and per animation tick. Averages and the longest run are kept here too, for every piece; not followed is the overlay, which has to be drawn. |

## Layouts that remember (`trellis-layout`, `tree`)

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **Hyprland** (`src/layout/algorithm/tiled/dwindle/DwindleAlgorithm.cpp`) | BSD-3-Clause *(behaviour only; zero code copied)* | Read: a binary tree; a new window halves a tile by its shape, the sibling of a closed one takes its room, a drag moves the nearest cut. Followed, and so are `rotatesplit` and `preselect` (2027-01-02). Different here: a turned part keeps its share, an outline shows the chosen side; the focused tile is halved, not the one under the pointer; least sizes move a cut; the tree survives a change of layout (`Algorithm.cpp` `updateTiledAlgo` builds a new one). |
| **sway** (`sway/commands/resize.c`, `sway/tree/container.c`) | MIT *(behaviour only; zero code copied)* | Read in parts and compared: containers with any number of children, which need rules for flattening. Trellis keeps two per cut. |
| **sway** (`sway/input/seatop_move_tiling.c`) | MIT *(behaviour only; zero code copied)* | Read 2027-01-01: where a dragged tile lands. Followed: the nearest edge within 30 % of the shorter side splits that tile, the middle swaps, and a drop on its own place cancels. Different here: its 30 pixels along the edge count for the edge of the whole area only, not for every container. |
| **KWin** (`src/tiles/tile.cpp`), **COSMIC** (`src/shell/layout/tiling/mod.rs`, its types) | GPL *(behaviour only; zero code copied)* | Read in parts and compared: trees with shares, kept per desktop and screen. |
| **KWin** (`src/tiles/tile.cpp`, `tilemanager.cpp`) | GPL *(behaviour only; zero code copied)* | `layouts::zones`: fixed places in parts of the screen, 25, 50 and 25 percent to begin with. There the windows of one place lie on top of each other; here they share it. |
| **KWin** (`src/tiles/tile.cpp`; `TileDelegate.qml` of its tile editor) | GPL *(behaviour only; zero code copied)* | `layouts::zones::edit`, `trellis-shell::zone_editor`: read 2027-01-02. Followed: edited over the real screen, buttons cut a place into halves or remove it, borders are dragged, a removed place gives its room to its neighbours. Different here: the room goes to one side, not half to each; no handles at the corners; places may have holes; everything works by keys; changes can be taken back, and nothing changes before it is saved. Ready-made sets to begin with: known behavior only; source not read. |
| **niri** (`src/layout/scrolling.rs`, in parts; wiki, Design Principles) | GPL-3.0 *(behaviour only; zero code copied)* | Read: opening a window must not resize the others. Followed as far as a tree can: only the halved tile changes. |

## Taking the screen over (`trellis-comp`: `wayland_drm/leftovers`, 2027-01-01)

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **niri** (`src/backend/tty.rs`) | GPL-3.0-or-later *(behaviour only; zero code copied)* | The model: it starts without switching the screens off, and removes what the one before left on all planes but the primary ones. |
| **COSMIC** (`src/backend/kms/device.rs`) | GPL-3.0-only *(behaviour only; zero code copied)* | Starts without a reset too. |
| **Anvil** (`anvil/src/udev.rs`) | MIT *(no code copied)* | Switches everything off first. Kept for several screens, a kernel that refuses, and after a crash. |

## Smaller pieces of behavior (`trellis-comp`, `trellis-workshop`)

Each is described in the `//!` docs of its module. No code was copied.

| Project / Reference | License | Role / Influence in Trellis |
| :--- | :--- | :--- |
| **Hyprland** (`start-hyprland`) and **KWin** (its wrapper) | BSD-3-Clause; GPL-2.0-or-later *(behaviour only; zero code copied)* | `crash_recovery`: starting again in a safe mode, locked if it was locked (Hyprland), on the same socket (KWin). The limit is Trellis' own. |
| **sway** (`sway/desktop/xwayland.c`) and **dwl** | MIT; GPL-3.0 *(behaviour only; zero code copied)* | `wayland_headless::x11_menus`: an X11 menu goes in front of the others when it opens. |
| **sway** | MIT *(behaviour only; zero code copied)* | `layer_shell::tray_menu` in the shell: the bar's menus close when another workspace comes into view, as sway closes open menus when its focus moves. |
| **i3** (`i3-sensible-terminal`, 098a025, by Han Boetes) | public domain *(behaviour only; zero code copied)* | `trellis_proto::terminals`: `$TERMINAL` comes first, then the first installed one of a list. |
| **systemd-oomd**, **atop** | LGPL-2.1-or-later, GPL-2.0-or-later *(behaviour only, from their documentation; zero code copied)* | `trellis_supervisor::stalls`: deciding by the kernel's pressure figures; keeping what was busy at the time. |
| **sway** (`cursor_warp_to_container`) | MIT *(behaviour only; zero code copied)* | `wayland_headless::window_keys`: the pointer goes to the middle of a window chosen with a key, unless it is over it. |
| **sway** (`config.in`, `swaynag`) | MIT *(behaviour only; zero code copied)* | `wayland_headless::power_menu`: `Super+Shift+E` asks before it logs out. |
| **niri** (`src/input/mod.rs`) and **sway** (`sway/input/keyboard.c`) | GPL-3.0-or-later / MIT *(behavior only; zero code copied)* | Shortcuts follow the letter in the layout in use, and a layout without Latin letters falls back to another one that has them (`trellis-comp::wayland_headless::keyboard_layout`). |
| **Anvil** and **niri** | MIT; GPL-3.0-or-later *(behaviour only; zero code copied)* | `wayland_headless::popup_place`: the screen is the room a menu is fitted into. Smithay computes the place, in the order xdg-shell sets. |
| **KDE** and **GNOME** session saving, **i3** (`i3-save-tree`) | GPL; BSD-3-Clause *(behaviour only; zero code copied)* | `scenes::save`: read and compared, for making a scene of what is open. |
| **Hyprland** (`exec [workspace N silent]`), **i3** (`append_layout`) | BSD-3-Clause *(known behavior only; source not read)* | One program on two workspaces of a scene: each start is for one window, and a window fills one place only. Trellis starts the second when the first has its window, because a browser hands a second start over to its first process (`scenes::start_later`, `scene_windows::handed_over`, 2027-01-02). |
| **KDE Plasma** (power settings of an Activity), **iOS** (Focus) | GPL-2.0-or-later / proprietary *(known behavior only; source not read)* | A scene has settings only while it is on (`scenes::while_on`, 2027-01-02). Unlike an Activity's they follow start and end, not what is in view, and what the user changes meanwhile stays. |
| **dmenu** scripts such as `passmenu` | MIT / GPL-2.0-or-later *(known behavior only; source not read)* | A menu of nothing gives back what was typed: `scenes::ask_name` asks for the name of a scene with the launcher's own menu (2027-01-02). |
| Text editors | - *(known behavior only)* | The start of a scene can be undone as one step, and what the user did since is not lost with it (`workspace::arrangement`, 2027-01-02). No desktop that was looked at undoes an arrangement. |
| **KDE Plasma** (saving a session on demand), **xdg-desktop-portal** (`OpenURI`) | GPL-2.0-or-later / LGPL-2.1-or-later *(known behavior only; source not read)* | The AI can ask to save what is open and have a scene open its files. New in Trellis: a card lists all of it, what was shown is what is written or opened, and a file that changed is asked about again (`scenes::save_for_ai`, `scenes::items_for_ai`, 2027-01-02). |
| **GNOME** (Keyboard Shortcuts in the menus of its programs), **Awesome** (its menu has "hotkeys") | GPL-2.0-or-later *(known behavior only; source not read)* | The list of shortcuts can be reached by mouse: last row of the bar's list of layouts (`trellis-shell::layer_shell::layout_menu`, 2027-01-02). |
| **Obsidian** and **Logseq** | proprietary; AGPL-3.0 *(behaviour only; zero code copied)* | `notes_file`: notes are plain Markdown in the user's own folder. |
