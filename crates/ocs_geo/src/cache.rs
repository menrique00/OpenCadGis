//! Tile cache policy: how long a stored tile may be used, when to go to the
//! network, what offline mode may show, and what to evict.
//!
//! Pure rules (no storage, no clock): the host passes the time and the
//! stored entries, and does what [`decide`] / [`eviction`] say.
//!
//! # Terms of use
//!
//! The cache is a **browsing cache**: tiles are kept for as long as the
//! service's HTTP `Cache-Control` allows (or a default lifetime), so the same
//! area is not downloaded again. Showing tiles **past** that lifetime without
//! a connection is offline use, which a service may forbid: ArcGIS services
//! say so with `exportTilesAllowed: false`. For those, offline mode only
//! shows tiles still within their lifetime ([`offline_use_allowed`]).

use std::collections::HashSet;

/// Lifetime of a tile whose response gave no usable `Cache-Control`.
pub const DEFAULT_TTL_SECS: u64 = 24 * 60 * 60;
/// Default disk budget for the tile cache.
pub const DEFAULT_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// Lifetime the service grants a response: `Some(seconds)` from `max-age`
/// (or `s-maxage`), `Some(0)` for `no-cache`, `None` for `no-store` (must
/// not be stored at all) — and the default lifetime when the header is
/// absent or says nothing about caching.
pub fn lifetime(cache_control: Option<&str>, default_ttl: u64) -> Option<u64> {
    let Some(header) = cache_control else {
        return Some(default_ttl);
    };
    let mut max_age = None;
    let mut no_cache = false;
    for directive in header.split(',') {
        let directive = directive.trim().to_ascii_lowercase();
        if directive == "no-store" {
            return None;
        }
        if directive == "no-cache" {
            no_cache = true;
        }
        if let Some(v) = directive
            .strip_prefix("s-maxage=")
            .or_else(|| directive.strip_prefix("max-age="))
        {
            if let Ok(secs) = v.trim_matches('"').parse::<u64>() {
                // s-maxage (shared caches) wins over max-age if both appear.
                if directive.starts_with("s-maxage") || max_age.is_none() {
                    max_age = Some(secs);
                }
            }
        }
    }
    if no_cache {
        return Some(0);
    }
    Some(max_age.unwrap_or(default_ttl))
}

/// What is stored about a tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryMeta {
    /// Unix seconds.
    pub fetched_at: u64,
    /// Unix seconds after which the tile is stale.
    pub expires_at: u64,
}

impl EntryMeta {
    pub fn is_fresh(&self, now: u64) -> bool {
        now < self.expires_at
    }
}

/// Whether a service lets tiles be shown offline past their lifetime.
/// Unknown (`None`, e.g. XYZ services) is allowed; ArcGIS services that
/// state `exportTilesAllowed: false` are not.
pub fn offline_use_allowed(export_tiles_allowed: Option<bool>) -> bool {
    export_tiles_allowed != Some(false)
}

/// What to do for one tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Use the stored tile; no request.
    UseCached,
    /// Request it. `stale_fallback`: if the request fails, the stored (stale)
    /// tile may be shown instead.
    Fetch { stale_fallback: bool },
    /// Show nothing for it (offline, nothing usable stored).
    Unavailable,
}

/// The decision for one tile given what is stored, the time, offline mode
/// and the service's offline permission.
pub fn decide(now: u64, entry: Option<EntryMeta>, offline: bool, offline_allowed: bool) -> Decision {
    match (entry, offline) {
        (Some(e), _) if e.is_fresh(now) => Decision::UseCached,
        (Some(_), false) => Decision::Fetch {
            stale_fallback: offline_allowed,
        },
        (Some(_), true) if offline_allowed => Decision::UseCached,
        (Some(_), true) => Decision::Unavailable,
        (None, false) => Decision::Fetch { stale_fallback: false },
        (None, true) => Decision::Unavailable,
    }
}

/// One stored tile, as eviction sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTile<K> {
    pub key: K,
    pub bytes: u64,
    /// Unix seconds of the last use.
    pub last_used: u64,
    pub expires_at: u64,
}

/// The tiles to delete so the cache fits in `max_bytes`: expired tiles
/// first (oldest use first), then the least recently used.
pub fn eviction<K: Clone + Eq + std::hash::Hash>(
    tiles: &[StoredTile<K>],
    max_bytes: u64,
    now: u64,
) -> Vec<K> {
    let total: u64 = tiles.iter().map(|t| t.bytes).sum();
    if total <= max_bytes {
        return Vec::new();
    }
    let mut order: Vec<&StoredTile<K>> = tiles.iter().collect();
    // Expired before fresh; within each, least recently used first.
    order.sort_by_key(|t| (t.expires_at > now, t.last_used));
    let mut excess = total - max_bytes;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for t in order {
        if excess == 0 {
            break;
        }
        if seen.insert(t.key.clone()) {
            out.push(t.key.clone());
            excess = excess.saturating_sub(t.bytes);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifetime_from_cache_control() {
        let d = DEFAULT_TTL_SECS;
        // As server.arcgisonline.com answers tiles (measured).
        assert_eq!(lifetime(Some("max-age=86400"), d), Some(86_400));
        assert_eq!(lifetime(Some("public, max-age=3600"), d), Some(3600));
        assert_eq!(lifetime(Some("max-age=600, s-maxage=7200"), d), Some(7200));
        assert_eq!(lifetime(Some("s-maxage=7200, max-age=600"), d), Some(7200));
        assert_eq!(lifetime(Some("no-store"), d), None);
        assert_eq!(lifetime(Some("max-age=60, no-store"), d), None);
        assert_eq!(lifetime(Some("no-cache"), d), Some(0));
        assert_eq!(lifetime(Some("public"), d), Some(d));
        assert_eq!(lifetime(Some("max-age=abc"), d), Some(d));
        assert_eq!(lifetime(None, d), Some(d));
    }

    #[test]
    fn decisions_online() {
        let fresh = EntryMeta { fetched_at: 0, expires_at: 100 };
        assert_eq!(decide(50, Some(fresh), false, true), Decision::UseCached);
        assert_eq!(decide(100, Some(fresh), false, true), Decision::Fetch { stale_fallback: true });
        assert_eq!(decide(100, Some(fresh), false, false), Decision::Fetch { stale_fallback: false });
        assert_eq!(decide(0, None, false, true), Decision::Fetch { stale_fallback: false });
    }

    #[test]
    fn decisions_offline_respect_the_service_terms() {
        let e = EntryMeta { fetched_at: 0, expires_at: 100 };
        // Within the lifetime: always fine.
        assert_eq!(decide(50, Some(e), true, false), Decision::UseCached);
        // Past it: only if the service allows offline use.
        assert_eq!(decide(500, Some(e), true, true), Decision::UseCached);
        assert_eq!(decide(500, Some(e), true, false), Decision::Unavailable);
        assert_eq!(decide(0, None, true, true), Decision::Unavailable);
        assert!(!offline_use_allowed(Some(false)), "ESRI basemaps");
        assert!(offline_use_allowed(Some(true)));
        assert!(offline_use_allowed(None));
    }

    #[test]
    fn eviction_takes_expired_then_least_recently_used() {
        let t = |key: &'static str, bytes, last_used, expires_at| StoredTile { key, bytes, last_used, expires_at };
        let tiles = [
            t("fresh-old", 100, 10, 1000),
            t("fresh-new", 100, 90, 1000),
            t("expired-new", 100, 80, 50),
            t("expired-old", 100, 20, 50),
        ];
        assert!(eviction(&tiles, 400, 100).is_empty(), "fits");
        assert_eq!(eviction(&tiles, 300, 100), vec!["expired-old"]);
        assert_eq!(eviction(&tiles, 200, 100), vec!["expired-old", "expired-new"]);
        assert_eq!(eviction(&tiles, 150, 100), vec!["expired-old", "expired-new", "fresh-old"]);
        assert_eq!(eviction(&tiles, 0, 100).len(), 4);
    }
}
