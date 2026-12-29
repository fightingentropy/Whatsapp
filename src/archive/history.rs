//! Desktop history dispatch. Keep the portable SQL entirely outside the
//! shipped library. In the fixture it targets an independent in-memory DB.
#[cfg(any(not(dune_text), test))]
use super::Archive as Original;
#[cfg(all(dune_text, feature = "demo", not(test)))]
struct Original {
    connection: rusqlite::Connection,
}

#[cfg(any(not(dune_text), feature = "demo", test))]
#[path = "history/portable.rs"]
mod portable;
#[cfg(test)]
pub(crate) use portable::{ADVANCED_STATUSES, like_pattern};

#[cfg(all(dune_text, not(test)))]
#[path = "history/desktop.rs"]
mod desktop;
#[cfg(all(dune_text, feature = "demo", not(test)))]
#[path = "history/diagnostics.rs"]
mod diagnostics;
#[cfg(all(dune_text, feature = "demo", not(test)))]
pub use diagnostics::compare;

#[cfg(all(feature = "demo", any(not(dune_text), test)))]
pub fn compare() -> anyhow::Result<serde_json::Value> {
    anyhow::bail!("Build the history fixture through dune/scripts/core.sh.")
}
