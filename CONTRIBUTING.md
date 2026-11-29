# Contributing to Trellis Desktop

Thank you for your interest in Trellis Desktop! Whether you are a Linux/Wayland veteran, a Rust enthusiast, or someone curious about living desktops, we welcome thoughtful contributions, issue reports, and architectural feedback.

## Guiding Principles
1. **Honest Engineering Over Hype:** We document what works, what is experimental, and what is still a dream. Please keep docs, comments, and PR descriptions grounded and transparent about trade-offs.
2. **Code as a Manual:** Write `//!` and `///` rustdoc explaining *why* a design choice exists, not just *what* a line does. Assume the next reader is a contributor seeing the crate for the first time.
3. **Rule #2 (Adversarial Robustness):** Assume invalid configs, misbehaving Wayland clients, sudden monitor unplugs, and malformed IPC frames will happen in the wild. Avoid `unwrap()`/`expect()`/`panic!()` and unchecked slicing in non-test code, and pair every feature with edge-case tests designed to survive `cargo mutants`.
4. **Research First:** Before building a Linux desktop subsystem from scratch, study how **GNOME, KDE, Hyprland, XFCE, Niri, COSMIC, and `dwl`** handle the tricky edge cases and document borrowed lessons + attribution.
5. **Versioned, Swappable Interfaces:** Keep crate boundaries behind explicit traits and SemVer protocol negotiation (`CURRENT_PROTOCOL_VERSION`) so subsystems remain independently testable and replaceable.
6. **Isolated Sandbox Testing:** Never write tests that mutate the user's real `~/.config` or live `WAYLAND_DISPLAY`; always use isolated temporary sockets/dirs and headless virtual outputs.

## Pre-PR Verification Checklist
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```
If you have `cargo-mutants` or nightly `miri` installed:
```bash
cargo mutants -p trellis-proto
cargo mutants -p trellis-comp
cargo +nightly miri test -p trellis-proto -p trellis-comp
```

## Branching & Tracking Progress
- Active development lives on the **`dev`** branch; **`main`** tracks adequately tested milestones. Please base feature branches and PRs on `dev`.
- Check [`STATUS.md`](./STATUS.md) and [`docs/ROADMAP.md`](./docs/ROADMAP.md) before starting work so efforts stay coordinated across human contributors and AI sessions.
