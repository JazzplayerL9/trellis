//! What a search provider is to Trellis.
//!
//! # Adding one
//! 1. A name in [`trellis_proto::ai_web_config::SearchChoice`].
//! 2. A type here that is a [`SearchProvider`], and a line in [`super::WebDesk::installed`].
//! 3. The tests in `trellis-ai/tests/web_lookup_e2e.rs` that are run for every provider, for the
//!    new one as well.
//!
//! What goes in, the limits, what the user is shown, stopping and the marks on what comes back
//! are [`super::WebDesk`]'s and the same for all.

use std::future::Future;
use std::pin::Pin;

use tokio::sync::mpsc;
use trellis_proto::web::{Lane, SearchAbout, SearchFound};

/// What to search for. Nothing else about the user or the desktop is ever given to a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchInput {
    /// Exactly these words, which the user has been shown. For a provider whose
    /// [`SearchAbout::words`] are known before.
    Words(String),
    /// What the user typed, out of which the provider chooses words. For the others.
    Typed(Lane),
}

/// Where a provider that chooses the words says which, once for each search as it begins; `None`
/// for a search whose words it does not know.
pub type Reports = mpsc::UnboundedSender<Option<String>>;

/// A search under way.
pub type Searching<'a> = Pin<Box<dyn Future<Output = Result<SearchFound, String>> + Send + 'a>>;

/// Someone who can search the web.
pub trait SearchProvider: std::fmt::Debug + Send + Sync {
    /// Whose search it is, where the words go and when they are known. The user is told this, so
    /// it has to be true.
    fn about(&self) -> SearchAbout;

    /// Searches. The future is dropped when the search has to stop: that must end everything it
    /// started. An error is a sentence for the user, without anything secret in it.
    fn search(&self, input: SearchInput, reports: Reports) -> Searching<'_>;
}
