//! Desktop history dispatch. Keep the portable SQL entirely outside the
//! shipped library. In the fixture it targets an independent in-memory DB.
#[cfg(any(not(blood_text), test))]
use super::Archive as Original;
#[cfg(all(blood_text, feature = "demo", not(test)))]
struct Original {
    connection: rusqlite::Connection,
}

#[cfg(any(not(blood_text), feature = "demo", test))]
#[path = "catalog.rs"]
pub(super) mod original_catalog;
#[cfg(any(not(blood_text), feature = "demo", test))]
#[path = "history/portable.rs"]
mod portable;
#[cfg(any(not(blood_text), test))]
pub(super) use original_catalog as catalog;
#[cfg(all(blood_text, not(test)))]
#[path = "history/catalog.rs"]
pub(super) mod catalog;
#[cfg(test)]
pub(crate) use portable::{ADVANCED_STATUSES, like_pattern};

#[cfg(all(blood_text, feature = "demo", not(test)))]
#[path = "history/catalog_checks.rs"]
mod catalog_checks;
#[cfg(all(blood_text, not(test)))]
#[path = "history/desktop.rs"]
mod desktop;
#[cfg(all(blood_text, feature = "demo", not(test)))]
#[path = "history/diagnostics.rs"]
mod diagnostics;
#[cfg(all(blood_text, feature = "demo", not(test)))]
pub use diagnostics::compare;

#[cfg(all(feature = "demo", any(not(blood_text), test)))]
pub fn compare() -> anyhow::Result<serde_json::Value> {
    anyhow::bail!("Build the history fixture through blood/scripts/core.sh.")
}

#[cfg(all(blood_text, not(test)))]
fn engine() -> super::Result<&'static crate::backend::desktop::Engine> {
    crate::backend::desktop::current().ok_or(rusqlite::Error::InvalidQuery)
}
