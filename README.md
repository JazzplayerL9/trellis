# Trellis Desktop

> *A minimal, resilient Rust + Wayland frame upon which a living, user-steered desktop and application set can grow.*

Trellis Desktop (`trellis`) is an exploratory GNU/Linux Wayland desktop environment written in **Rust (2024 Edition)**. It explores a simple premise: what if a lean, `dwl`-inspired tiling compositor and an immediate-mode **`egui`** shell were architected from day one for safe human + AI co-development, composable MCP tooling, compositor-enforced privacy, and layered failure recovery?

> **Status & Expectations:** Trellis runs as a **daily-driver experiment on bare metal** (`trellis-comp --drm` on Arch Linux): tiling, a live status bar, XWayland, a session lock protocol, and in-session reloads that keep terminals alive. It is still young and rough: there is no lock-screen client, no multi-monitor hotplug, and much of the long-term vision (voice co-creation, Craft & Graft app generation, AI/MCP integration) is planned rather than built. See [`STATUS.md`](./STATUS.md) for an honest, live view of what builds, what is tested, and what is next.

---

## What We're Aiming For (An Everyday Example)

> **Day 1:** *"Make me a status monitor for my system."*
> Trellis spins up a lightweight, ephemeral immediate-mode tool in seconds—no 400 MB install, no clutter in your app menu. When you close it, it rests quietly in a tiny local tool archive instead of polluting your system.
>
> **Three weeks later:** *"Hey, do you remember that status monitor you made? What if we used that as a network monitor too, and added X, Y, and Z to it?"*
>
> **Trellis:** *"Sure, no problem. By the way, it seems like we're getting more use out of this monitor—did you want to make it a permanent feature for your desktop?"*
>
> **You:** *"Sure!"*
>
> **Trellis:** *"Cool, we'll make it a project so we can keep adding to it over time if you need. Creating a repository and committing the first iteration of... what did you want to call it?"*
>
> **You:** *"You give it a name."*
>
> **Trellis:** *"Rusty Window it is!"*

*(And just as easily: **"Status monitor slide-out please"** → **"Put that in cold storage so it doesn't confuse a new one"** moves the runnable app to a reference database and frees the name; **"Forget that app"** removes the app completely while keeping a tiny distilled concept card of what worked for a future rebuild.)*

*(That organic lifecycle—**ephemeral sprout → slide-out / cold storage / composted concept → adapt on demand → graduate into a real standalone Rust + `egui` Git repository**—is our north star for Phases 3–4, already modeled as a versioned contract in `trellis-proto::tool_lifecycle`.)*

---

## Core Ideas Being Explored

1. **Software Is Just a Tool (On-Demand Tooling):** Most everyday computing tasks don't need a permanent 400 MB application suite. Trellis treats software as lightweight, on-demand tooling: spin up a bespoke tool for today's task, adapt it to a new role tomorrow, discard/prune it cleanly when done, and solidify only the tools that genuinely earn a permanent home.
2. **Boring Compositor, Malleable Shell:** Keep the Wayland compositor (`trellis-comp`, Smithay) small and `dwl`-minimal so UI experiments in the shell (`trellis-shell`, `egui` + `wgpu`) cannot bring down your open windows.
3. **Process-Boundary Privacy Blackout:** Isolate AI, voice, craft, and local MCP services behind a single broker (`trellis-supervisor`). Toggling Privacy Blackout via a hardcoded compositor chord severs AI/MCP IPC connections today; severing Wayland/AT-SPI/PipeWire handles and freezing AI cgroups is planned.
4. **Rule #2 — If There Is a Way to Break It, Someone Will:** Harsh Clippy lints (`pedantic`, `nursery`, no `unwrap`/`expect`/`panic`/unchecked indexing in production paths), adversarial unit & integration tests, `cargo mutants`, Miri UB checks, schema-validated hot-reload, Git/SQLite rollback ledgers, and planned boot-level A/B fallbacks.
5. **Living Desktop & Application Set (Phases 3–4):** Start with instant TOML hot-reload and sandboxed Rhai `egui` widgets/ephemeral tools, promote keepers into manifest-sandboxed native Rust + `egui` apps sharing live themes and AccessKit/MCP introspection, and explore evidence-driven "Craft & Graft" tooling with explicit SPDX attribution.

---

## Early Phase 1 Previews (Headless Compositor Renders)

*Generated directly by `cargo run -p trellis-comp -- --render-preview docs/screenshots` from `CompositorCore`'s real `dwl` master-stack geometry solver, live TOML theme tokens, and Privacy Blackout pass (headless visual harness; the live `--drm` and `--nested` backends composite real client windows).*

### Default Forest Palette & Master-Stack Tiling (`[]=`)
![Trellis Phase 1 Master-Stack Tiling Preview](./docs/screenshots/trellis-phase1-tiling.png)

### Compositor-Enforced Privacy Blackout Mode
![Trellis Phase 1 Privacy Blackout Preview](./docs/screenshots/trellis-phase1-privacy.png)

---

## Current Project Status

| Area | Phase | Status |
| :--- | :--- | :--- |
| `trellis-proto` (TOML config, JSON Schema, State Graph, IPC, private runtime dirs) | 1 | Working, tested |
| `trellis-supervisor` (config hot-reload, State Graph broker, Privacy gate, logind/UPower/PipeWire bridges) | 1–2 | Working, tested |
| `trellis-comp` (`dwl` tiling, rules, scratchpads, popups, XWayland, `ext-session-lock-v1`, bare-metal `--drm`) | 1–2 | Daily-driver experiment |
| `trellis-comp --session` reloads (socket kept alive, shpool terminals, app relaunch) | 2 | Working; needs more live testing |
| `trellis-shell` (`wlr-layer-shell` bar, `Super+R` launcher) | 1–2 | Working |
| `trellis-boot-guard` (UAPI boot counting, pstore forensics) | 2 | Built and tested, not yet wired into boot |
| `trellis-rhai-host` (sandboxed Rhai sprouts + SQLite tool archive) | 3 | Library only; not yet in the shell |
| Lock-screen client, idle, multi-monitor hotplug, AI Console, MCP | 2–3 | Planned |
| Voice Workshop, Craft & Graft, Living App SDK | 4 | Planned |

See [`STATUS.md`](./STATUS.md) for the granular task checklist and [`docs/ROADMAP.md`](./docs/ROADMAP.md) for full phase criteria.

---

## Developer Quickstart

### Prerequisites (GNU/Linux)
- Rust toolchain supporting **Edition 2024** (`rustc >= 1.85`)
- Wayland & graphics development libraries (`wayland-server`, `wayland-client`, `xkbcommon`, `libinput`, `libudev`, `gbm`, `libdrm`, `vulkan` / `egl`)
- `libseat` (`seatd`) for the bare-metal `--drm` session
- Optional: `xorg-xwayland` (X11 apps), `shpool` (terminals survive reloads), `foot` (default terminal)
- Optional for mutation testing: `cargo install cargo-mutants`

### Build, Lint, Test & Read the Manual
Every crate is documented as a readable manual via `rustdoc`:

```bash
# The canonical gate: fmt check, strict Clippy, all tests, rustdoc (run before every commit)
./scripts/verify.sh

# Or individually:
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace

# Generate and open the full crate-level developer manual
cargo doc --workspace --no-deps --open

# Mutation test a crate (verify tests actually catch logic bugs)
cargo mutants -p trellis-proto

# Check pure-Rust crates for undefined behavior with Miri (requires nightly + miri component)
cargo +nightly miri test -p trellis-proto -p trellis-comp
```

---

## Documentation Map

- [`STATUS.md`](./STATUS.md) — **Start here!** Live WIP, completed items, ordered next-up TODOs, and Session Handoff Log (designed for both human contributors and hopping between AI models).
- [`AGENTS.md`](./AGENTS.md) — Operating manual for AI agents and contributors picking up tasks cleanly.
- [`CONTRIBUTING.md`](./CONTRIBUTING.md) — Engineering standards, Rule #2 adversarial testing expectations, and PR/commit conventions.
- [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) — Complete system architecture, threat boundaries, and crate layout.
- [`docs/ROADMAP.md`](./docs/ROADMAP.md) — Detailed Phase 1–4 task breakdown and acceptance criteria.

---

## License & Attribution

Licensed under the **MIT License** (see [`LICENSE`](./LICENSE)). Any ideas, algorithms, or grafted features inspired by third-party open-source software are tracked with explicit SPDX license review and upstream credit in [`ATTRIBUTION.md`](./ATTRIBUTION.md) (and per-app `ATTRIBUTION.md` files for future Living Apps).
