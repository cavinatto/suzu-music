//! Asks GitHub whether there is a newer version of the app.

use crate::api;

const LATEST: &str = "https://api.github.com/repos/cavinatto/suzu-music/releases/latest";

/// Page with the newest version.
pub const PAGE: &str = "https://github.com/cavinatto/suzu-music/releases/latest";

/// The newer version, if there is one. Stays quiet offline or while nothing was published.
pub fn newer() -> Option<String> {
    let response = api::connection().get(LATEST).header("User-Agent", "SuzuMusic").call().ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    let v = api::read_json(response).ok()?;
    let version = v["tag_name"].as_str()?.trim_start_matches('v');
    is_newer(version, env!("CARGO_PKG_VERSION")).then(|| version.into())
}

fn is_newer(other: &str, own: &str) -> bool {
    let read = |v: &str| v.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<u32>>>();
    matches!((read(other), read(own)), (Some(a), Some(b)) if a > b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.2.0", "0.1.9") && is_newer("0.10.0", "0.9.0"));
        assert!(!is_newer("0.1.0", "0.1.0") && !is_newer("0.0.9", "0.1.0") && !is_newer("nightly", "0.1.0"));
    }
}
