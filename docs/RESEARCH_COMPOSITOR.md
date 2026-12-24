# Research Notes: Compositor Architecture & Prior Art

> **Rule #5 (Research First):** Before wiring `trellis-comp`'s live Smithay Wayland backend
> and headless self-test harness, we surveyed how mature Linux desktops and modern Wayland
> compositors handle backends, virtual outputs, decorations, layer-shell panels, and
> automated testing.

---

> **Status:** notes from the start of the project (November 2026), kept as background. The plan in
> section 2 has been carried out. Trellis has since added short animations, shadows and rounded
> corners. Later research is in the `//!` docs of each module and in [`ATTRIBUTION.md`](../ATTRIBUTION.md).

## 1. Surveyed Projects & Key Lessons

### XFCE (`xfwl4`) — Clean-Slate Rust + Smithay
- **What they did:** Rather than retrofitting decades of X11 assumptions in `xfwm4`, XFCE's Wayland effort (`xfwl4`) started fresh in **Rust using Smithay** and adopted standard `wlr-layer-shell-v1` protocols so panels, drop-down terminals, and desktop components stay decoupled from the compositor.
- **What Trellis adopts:** Keep `trellis-comp` small, Wayland-native, and protocol-driven (`wlr-layer-shell-v1`, `xdg-decoration-unstable-v1`), leaving all shell chrome out-of-process in `trellis-shell`.

### Niri (`YaLTeR/niri`) — Shared Headless Virtual Outputs & IPC Screenshots
- **What they did:** Niri shares its virtual output creation pathway (`create_headless_output`) between **automated headless integration tests** and **user-facing virtual outputs**, and offers compositor-native IPC screenshot actions (`screenshot-screen`, `screenshot-window`) that render a target cleanly without overlap artifacts.
- **What Trellis adopts:**
  1. Build **`trellis-comp --headless`** *first* on top of the exact same `CompositorCore` used by nested and DRM modes, running inside an isolated temporary `XDG_RUNTIME_DIR` so agents and CI can self-test Wayland clients end-to-end without touching the user's live desktop.
  2. Reuse that same headless virtual output in Phase 4 (`trellis-craft`) to launch and visually verify crafted Living Apps off-screen.

### COSMIC (`cosmic-comp` on Smithay) — Avoid Coupling Outputs to DRM Handles
- **What we learned:** Smithay's KMS/DRM backend naturally associates outputs with physical DRM `connector::Handle`s, which makes adding software/virtual outputs harder if the rest of the compositor assumes every `Output` has a DRM handle.
- **What Trellis adopts:** Keep `trellis-comp`'s core (`CompositorCore`) completely backend-agnostic (`Output` identified by connector/logical string like `"HEADLESS-0"`, `"winit-0"`, `"eDP-1"`). Backend modules (`wayland_headless`, future `wayland_winit` and `wayland_drm`) translate between backend events and `CompositorCore`.

### Hyprland — Automatic `HEADLESS-0` Fallback & Protocol-Based Capture
- **What they did:** When started without any physical monitor attached, Hyprland automatically creates a `HEADLESS-0` virtual output (`1920x1080@60Hz`) so the compositor remains reachable and functional; screen capture flows through `wlr-screencopy-unstable-v1` and portals.
- **What Trellis adopts:** Default headless/fallback output naming (`HEADLESS-0`, `1920x1080@60Hz`) and strict compositor-level gating of capture protocols during Privacy Blackout Mode.

### KDE Plasma (KWin) vs. GNOME (Mutter) — SSD/CSD & Layer-Shell Real Estate
- **SSD vs. CSD (`xdg-decoration-unstable-v1`):**
  - **GNOME Mutter** leaned into Client-Side Decorations (GTK HeaderBars), which works inside a single toolkit ecosystem but causes inconsistent borders across mixed Linux apps.
  - **KDE KWin** implements `xdg-decoration-unstable-v1` cleanly so the compositor and clients negotiate **Server-Side Decorations (SSD)** for unified framing.
  - **Trellis decision:** Implement `zxdg_decoration_manager_v1` requesting `ServerSide` (matching KWin and `dwl` thin borders) while tolerating CSD-only clients without crashing.
- **Layer Shell & Exclusive Zones (`wlr-layer-shell-v1`):**
  - **GNOME** kept its top bar coupled inside GNOME Shell rather than adopting `wlr-layer-shell-v1`; **KDE** initially built `org_kde_plasma_surface` before aligning with ecosystem standards; **wlroots / XFCE / COSMIC** standardize on `wlr-layer-shell-v1` (`background`, `bottom`, `top`, `overlay`) with **exclusive zones** shrinking the tiled work area.
  - **Trellis decision:** Implement `zwlr_layer_shell_v1` directly in `trellis-comp` (via `smithay::wayland::shell::wlr_layer`) so status bars reserve exclusive zones cleanly through standard Wayland protocol rather than hardcoded assumptions.

### `dwl` — Minimalism as a Stability Feature
- **What they did:** ~3,000 lines of focused tiling logic: 9-tag bitmasks per output, master-stack (`nmaster`/`mfact`), monocle, floating, thin borders, zero animation bloat.
- **What Trellis adopts:** Keep `CompositorCore` pure, deterministic, and verifiable under `cargo mutants` and Miri, while pushing all visual richness into disposable out-of-process `egui` clients.

---

## 2. Resulting Phase 1.3b Implementation Plan
1. Add `smithay = "0.7.0"` (minimal `wayland_frontend` + `desktop` features — no `libseat` required for headless/nested development).
2. Implement `trellis-comp/src/wayland_headless.rs`: a real Wayland display server exposing `wl_compositor`, `wl_shm`, `wl_output` (`HEADLESS-0`), `xdg_wm_base`, `zxdg_decoration_manager_v1` (enforcing `ServerSide`), and `zwlr_layer_shell_v1`, wired directly into `CompositorCore`.
3. Write an isolated end-to-end integration test (`tests/headless_wayland.rs`) using a real `wayland-client` inside a throwaway `/tmp/trellis-test-*` `XDG_RUNTIME_DIR` to verify real `xdg_toplevel` mapping, `ServerSide` decoration negotiation, and `dwl` master-stack geometry configures.
4. Add deterministic headless PNG snapshot rendering so CI, AI agents, and `README.md` can inspect authentic rendered frames of Trellis without needing a physical display.
