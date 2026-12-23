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
| **PipeWire** (`pipewire.org`) & **FreeDesktop `UPower` / `power-profiles-daemon`** | MIT / GPL-2.0+ *(public protocols & D-Bus specs)* | Reactive `AudioState` (sink/source volume, mute, capture-stream awareness for Privacy Blackout) and `PowerState` (battery, charging, lid, power profiles) State Graph contracts. |

---

## Architectural Inspirations & References (Live Session: XWayland, Popups, Reload Persistence)

| Project / Specification | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **Smithay `xwayland` / `X11Wm` + `anvil` reference compositor** (`github.com/Smithay/smithay`) | MIT | Rootless `Xwayland` spawning, `X11Wm` window management, and the `XwmHandler` callback structure in `crates/trellis-comp/src/xwayland_bridge.rs` follow Smithay's documented API and `anvil` example. |
| **Smithay `desktop::PopupManager`** | MIT | `xdg_popup` tracking and the popup placement rule (window position + popup offset − popup geometry origin) used when rendering and hit-testing menus. |
| **KDE `kwin_wayland_wrapper`** (`invent.kde.org/plasma/kwin`, MR 483) and **`wl-restart`** (`github.com/ferdi265/wl-restart`) | GPL-2.0-or-later / GPL-3.0-or-later *(idea and documented behavior only; zero code copied)* | Holding the Wayland listening socket in a parent process and passing it to each compositor instance (`--wayland-fd`) so reconnect-capable clients survive a compositor restart: independent MIT implementation in `crates/trellis-comp/src/session_wrapper.rs`. |
| **Qt Wayland compositor-restart support** (`QT_WAYLAND_RECONNECT`, Qt ≥ 6.6; D. Edmundson's write-up) | LGPL-3.0 / GPL *(environment-variable interface only)* | Qt6 apps reconnect to the new compositor after `trellis-reload`; Trellis exports the variable and skips relaunching apps whose old process reconnected. |
| **`shpool`** (`github.com/shell-pool/shpool`) | Apache-2.0 *(used as an external program via its CLI; no code included)* | Terminal sessions that outlive the compositor: Trellis terminals run `shpool attach`, and reloads reattach them (`crates/trellis-comp/src/persistence.rs`). |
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
| **VS Code, `JetBrains` IDEs, Helix** (project root detection) | MIT / Apache-2.0 / MPL-2.0 (concept only) | "The project is the nearest ancestor with `.git`", including `.git` *files* for worktrees and submodules. |
| **Claude Code** (`--print`, `--output-format json`, `--session-id` / `--resume`, `--worktree`, `--allowedTools` / `--disallowedTools`) | Proprietary (CLI behavior only) | The worker drives Claude Code headless. Each project gets one resumable session, so context carries across remarks, and its own git worktree and branch, so the user's checkout is never touched while it runs. |

## Architectural Inspirations & References (Milestone 7: `Super+N` Quick-Note Popup)

| Project / Source | Upstream License | What Inspired Trellis |
| :--- | :--- | :--- |
| **GNOME Shell (`Main.pushModal`), KDE KRunner + KWin focus chain, Hyprland layer-surface focus, COSMIC `cosmic-launcher` / `cosmic-comp` focus stack** | GPL-2.0-or-later / GPL-2.0-or-later / BSD-3-Clause / GPL-3.0-only *(behavior read from upstream source; zero code copied)* | `Super+N` quick-note popup focus: all four keep (or restore) the window the user was looking at, and KWin/Hyprland/COSMIC hand focus back to the most recently focused window when the overlay closes. Trellis captures the target window id in the compositor at the chord (the popup is a real toplevel, as in KWin) and returns focus via a `dwl`-style focus history on close (`crates/trellis-shell/src/note_popup.rs`, `CompositorCore::unmap_window`). |
