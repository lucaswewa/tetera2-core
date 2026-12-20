//! The `system` Thing: the core as a whole, for its clients.

use teta_wot::prelude::*;

/// The version of the core's API, which tetera2's UI checks before it goes on (tetera2's
/// ADR-0004, the version handshake). It changes only when the API does, not with each release.
pub const API_VERSION: &str = "0.2.0";

/// The core as a whole.
#[derive(Debug, Thing)]
pub struct System {}

#[thing_impl]
impl System {
    /// The version of the core's API, such as "0.1.0". It changes only when the API does.
    #[property]
    async fn api_version(&self) -> String {
        API_VERSION.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_api_version_is_major_minor_patch() {
        let version = System::default().api_version().await;
        assert_eq!(version, API_VERSION);
        let numbers: Vec<&str> = version.split('.').collect();
        assert_eq!(numbers.len(), 3, "{version}");
        assert!(
            numbers
                .iter()
                .all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())),
            "{version}"
        );
    }
}
