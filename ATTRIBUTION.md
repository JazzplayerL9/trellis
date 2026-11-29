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
| **Smithay** (`github.com/Smithay/smithay`) | MIT | Planned Rust Wayland compositor foundation for `trellis-comp` and `smithay-egui` last-resort overlay concept. |
| **`egui` & `egui_mcp`** (`github.com/emilk/egui`, `rerun-io/egui_crates`) | MIT OR Apache-2.0 | Immediate-mode shell rendering (`egui 0.37`) and planned AccessKit-backed MCP UI introspection for `trellis-app-sdk`. |
| **CraftAnything** & **REA (`morluto/rea`)** | Reference workflows | Evidence-driven `MECHANICS.md` / `mechanics.json` separation of observed facts from estimates and automated verification rounds planned for `trellis-craft`. |
