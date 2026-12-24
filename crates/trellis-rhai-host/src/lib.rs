//! Sandboxed Rhai ephemeral sprout runtime and SQLite Quiet Tool Archive for **Trellis Desktop**.
//!
//! Implements Trellis's **"Software Is Just a Tool"** lifecycle:
//! - [`sandbox`]: Hard-sandboxed [`sandbox::RhaiHost`] evaluating ephemeral Rhai scripts
//!   against a read-only projection of [`trellis_proto::StateSnapshot`] with operation caps,
//!   panic isolation, disabled `eval`, and strict Privacy Blackout refusal.
//! - [`api`]: every function a script can call, the `state` it reads, and the reference that
//!   describes both (tested against the real registrations).
//! - [`storage`]: a widget's own small, bounded memory.
//! - [`widgets`]: desktop widgets on top of the archive: where they are, who made them, how
//!   long they stay, and the folder where kept ones are readable files.
//! - [`ui_tree`]: Bounded declarative [`ui_tree::UiNode`] AST rendered by `trellis-shell`.
//! - [`archive`]: SQLite-backed [`archive::ToolArchiveStore`] supporting ephemeral creation,
//!   summon/adapt graduation detection, **Cold Storage** (slug-freeing reference archive),
//!   **Forget / Compost** (code deletion with retained [`trellis_proto::ConceptCard`]), and
//!   standalone Rust + `egui` project graduation (e.g., *Rusty Window*).

pub mod api;
pub mod archive;
pub mod error;
pub mod sandbox;
pub mod storage;
pub mod ui_tree;
pub mod widgets;

pub use api::reference::reference;
pub use api::state::SystemReadings;
pub use archive::{
    AdaptationOutcome, ArchivedTool, DEFAULT_GRADUATION_THRESHOLD, GraduatedScaffold,
    ReferenceSearchResult, ToolArchiveStore, normalize_package_name,
};
pub use error::{Result, RhaiHostError};
pub use sandbox::{
    DEFAULT_MAX_OPERATIONS, RhaiHost, SandboxLimits, WidgetInput, WidgetOutput, WidgetScript,
};
pub use storage::WidgetStorage;
pub use ui_tree::{
    BadgeTone, MAX_SPARKLINE_POINTS, MAX_UI_DEPTH, MAX_UI_NODES, MAX_UI_TEXT_LEN, MAX_UI_TREE_TEXT,
    UiNode,
};
pub use widgets::{NewWidget, Origin, Widget, WidgetStore};
