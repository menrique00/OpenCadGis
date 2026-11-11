//! Disk cache of map tiles: one SQLite database under the user's
//! configuration directory (desktop only; the web build keeps tiles in
//! memory).
//!
//! What to store, for how long and what offline mode may show is decided by
//! `ocs_geo::cache` (from each response's `Cache-Control` and the service's
//! terms); this module only stores, reads, counts and evicts.
//!
//! Schema (version 1):
//!
//! | column | |
//! |---|---|
//! | `provider` | provider id and service URL (`esri.world_imagery|https://…`) |
//! | `z`, `x`, `y` | level, column, row |
//! | `format` | `jpeg`, `png`, `webp` |
//! | `image` | the tile bytes as downloaded |
//! | `fetched_at`, `expires_at`, `last_used` | Unix seconds |
//! | `bytes` | size of `image` |

#![cfg(not(target_arch = "wasm32"))]

use ocs_geo::cache::{eviction, EntryMeta, StoredTile};
use ocs_geo::tiles::TileId;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

/// Database file under the configuration directory.
pub(crate) const FILE_NAME: &str = "geo_tile_cache.sqlite";
/// Writes between two size checks.
const LIMIT_CHECK_EVERY: u32 = 64;

/// A stored tile.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CachedTile {
    pub bytes: Vec<u8>,
    pub meta: EntryMeta,
}

/// Cache contents for the administration command.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct CacheStats {
    pub tiles: u64,
    pub bytes: u64,
    pub expired: u64,
    /// Per provider key: tiles, bytes.
    pub providers: Vec<(String, u64, u64)>,
}

pub(crate) struct TileStore {
    conn: Mutex<Connection>,
    path: PathBuf,
    writes: AtomicU32,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl TileStore {
    pub(crate) fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS tiles (
                 provider   TEXT    NOT NULL,
                 z          INTEGER NOT NULL,
                 x          INTEGER NOT NULL,
                 y          INTEGER NOT NULL,
                 format     TEXT    NOT NULL,
                 image      BLOB    NOT NULL,
                 fetched_at INTEGER NOT NULL,
                 expires_at INTEGER NOT NULL,
                 last_used  INTEGER NOT NULL,
                 bytes      INTEGER NOT NULL,
                 PRIMARY KEY (provider, z, x, y)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS tiles_last_used ON tiles (last_used);
             CREATE TABLE IF NOT EXISTS services (
                 provider   TEXT    NOT NULL PRIMARY KEY,
                 body       BLOB    NOT NULL,
                 fetched_at INTEGER NOT NULL
             );
             PRAGMA user_version = 1;",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
            writes: AtomicU32::new(0),
        })
    }

    /// The application's store, opened on first use; `None` when it cannot
    /// be opened (the map then works from memory and the network only).
    pub(crate) fn global() -> Option<&'static TileStore> {
        static STORE: OnceLock<Option<TileStore>> = OnceLock::new();
        STORE
            .get_or_init(|| {
                let path = crate::config::config_dir()?.join(FILE_NAME);
                TileStore::open(&path)
                    .map_err(|e| log::warn!("map tile cache disabled ({}): {e}", path.display()))
                    .ok()
            })
            .as_ref()
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The stored tile, marking it used.
    pub(crate) fn get(&self, provider: &str, tile: TileId) -> Option<CachedTile> {
        let conn = self.conn();
        let row = conn
            .query_row(
                "SELECT image, fetched_at, expires_at FROM tiles
                 WHERE provider = ?1 AND z = ?2 AND x = ?3 AND y = ?4",
                params![provider, tile.level, tile.col, tile.row],
                |r| {
                    Ok(CachedTile {
                        bytes: r.get(0)?,
                        meta: EntryMeta {
                            fetched_at: r.get::<_, i64>(1)? as u64,
                            expires_at: r.get::<_, i64>(2)? as u64,
                        },
                    })
                },
            )
            .optional()
            .map_err(|e| log::warn!("map tile cache read: {e}"))
            .ok()
            .flatten()?;
        let _ = conn.execute(
            "UPDATE tiles SET last_used = ?5 WHERE provider = ?1 AND z = ?2 AND x = ?3 AND y = ?4",
            params![provider, tile.level, tile.col, tile.row, now_secs() as i64],
        );
        Some(row)
    }

    /// Stores (or replaces) a tile; keeps the cache within `max_bytes`.
    pub(crate) fn put(
        &self,
        provider: &str,
        tile: TileId,
        format: &str,
        image: &[u8],
        meta: EntryMeta,
        max_bytes: u64,
    ) {
        {
            let conn = self.conn();
            if let Err(e) = conn.execute(
                "INSERT OR REPLACE INTO tiles
                 (provider, z, x, y, format, image, fetched_at, expires_at, last_used, bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?7, ?9)",
                params![
                    provider,
                    tile.level,
                    tile.col,
                    tile.row,
                    format,
                    image,
                    meta.fetched_at as i64,
                    meta.expires_at as i64,
                    image.len() as i64
                ],
            ) {
                log::warn!("map tile cache write: {e}");
                return;
            }
        }
        if self.writes.fetch_add(1, Ordering::Relaxed).is_multiple_of(LIMIT_CHECK_EVERY) {
            self.enforce_limit(max_bytes, now_secs());
        }
    }

    /// Evicts tiles until the cache fits in `max_bytes` (expired first,
    /// then least recently used). Returns how many were removed.
    pub(crate) fn enforce_limit(&self, max_bytes: u64, now: u64) -> usize {
        let conn = self.conn();
        let total: i64 = conn
            .query_row("SELECT COALESCE(SUM(bytes), 0) FROM tiles", [], |r| r.get(0))
            .unwrap_or(0);
        if (total as u64) <= max_bytes {
            return 0;
        }
        let Ok(mut stmt) = conn.prepare("SELECT provider, z, x, y, bytes, last_used, expires_at FROM tiles") else {
            return 0;
        };
        let tiles: Vec<StoredTile<(String, i64, i64, i64)>> = stmt
            .query_map([], |r| {
                Ok(StoredTile {
                    key: (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?),
                    bytes: r.get::<_, i64>(4)? as u64,
                    last_used: r.get::<_, i64>(5)? as u64,
                    expires_at: r.get::<_, i64>(6)? as u64,
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        drop(stmt);
        let doomed = eviction(&tiles, max_bytes, now);
        let tx = conn.unchecked_transaction();
        for (p, z, x, y) in &doomed {
            let _ = conn.execute(
                "DELETE FROM tiles WHERE provider = ?1 AND z = ?2 AND x = ?3 AND y = ?4",
                params![p, z, x, y],
            );
        }
        if let Ok(tx) = tx {
            let _ = tx.commit();
        }
        doomed.len()
    }

    pub(crate) fn stats(&self, now: u64) -> CacheStats {
        let conn = self.conn();
        let mut stats = CacheStats::default();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT provider, COUNT(*), SUM(bytes), SUM(expires_at <= ?1) FROM tiles GROUP BY provider ORDER BY provider",
        ) {
            if let Ok(rows) = stmt.query_map([now as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, i64>(3)? as u64,
                ))
            }) {
                for (p, n, b, e) in rows.flatten() {
                    stats.tiles += n;
                    stats.bytes += b;
                    stats.expired += e;
                    stats.providers.push((p, n, b));
                }
            }
        }
        stats
    }

    /// Deletes every tile (of providers whose key starts with `prefix`, or
    /// all). Returns how many were removed.
    pub(crate) fn clear(&self, prefix: Option<&str>) -> usize {
        let conn = self.conn();
        let removed = match prefix {
            Some(p) => conn.execute("DELETE FROM tiles WHERE provider LIKE ?1 || '%'", params![p]),
            None => conn.execute("DELETE FROM tiles", []),
        }
        .unwrap_or(0);
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;");
        removed
    }

    /// Stores a service description (`?f=json`), so the map can start
    /// without a connection.
    pub(crate) fn put_service(&self, provider: &str, body: &[u8]) {
        let _ = self.conn().execute(
            "INSERT OR REPLACE INTO services (provider, body, fetched_at) VALUES (?1, ?2, ?3)",
            params![provider, body, now_secs() as i64],
        );
    }

    pub(crate) fn get_service(&self, provider: &str) -> Option<Vec<u8>> {
        self.conn()
            .query_row("SELECT body FROM services WHERE provider = ?1", params![provider], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// Deletes expired tiles. Returns how many were removed.
    pub(crate) fn purge_expired(&self, now: u64) -> usize {
        self.conn()
            .execute("DELETE FROM tiles WHERE expires_at <= ?1", params![now as i64])
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (TileStore, PathBuf) {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ocs_tile_cache_test_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(FILE_NAME);
        (TileStore::open(&path).unwrap(), dir)
    }

    const T: TileId = TileId { level: 16, row: 29218, col: 15266 };
    const P: &str = "esri.world_imagery|https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer";

    #[test]
    fn put_get_round_trip_and_survives_reopening() {
        let (s, dir) = store();
        let meta = EntryMeta { fetched_at: 1000, expires_at: 1000 + 86_400 };
        assert_eq!(s.get(P, T), None);
        s.put(P, T, "jpeg", b"\xFF\xD8\xFFdata", meta, u64::MAX);
        assert_eq!(s.get(P, T), Some(CachedTile { bytes: b"\xFF\xD8\xFFdata".to_vec(), meta }));
        let path = s.path().to_path_buf();
        drop(s);
        let again = TileStore::open(&path).unwrap();
        assert_eq!(again.get(P, T).map(|c| c.meta), Some(meta), "persisted on disk");
        assert_eq!(again.get("other", T), None, "keyed by provider");
        again.put_service(P, b"{\"mapName\":\"x\"}");
        assert_eq!(again.get_service(P).as_deref(), Some(&b"{\"mapName\":\"x\"}"[..]));
        assert_eq!(again.get_service("other"), None);
        drop(again);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stats_clear_and_purge() {
        let (s, dir) = store();
        for col in 0..10 {
            let t = TileId { col, ..T };
            let expires = if col < 3 { 50 } else { 10_000 };
            s.put(P, t, "jpeg", &[0u8; 100], EntryMeta { fetched_at: 0, expires_at: expires }, u64::MAX);
        }
        s.put("user.x|https://t", T, "png", &[0u8; 40], EntryMeta { fetched_at: 0, expires_at: 10_000 }, u64::MAX);
        let st = s.stats(100);
        assert_eq!((st.tiles, st.bytes, st.expired), (11, 1040, 3));
        assert_eq!(st.providers.len(), 2);
        assert_eq!(s.purge_expired(100), 3);
        assert_eq!(s.clear(Some("user.x")), 1);
        assert_eq!(s.stats(100).tiles, 7);
        assert_eq!(s.clear(None), 7);
        assert_eq!(s.stats(100), CacheStats::default());
        drop(s);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_size_limit_evicts_expired_then_least_recently_used() {
        let (s, dir) = store();
        let now = now_secs();
        for col in 0..5u32 {
            let t = TileId { col, ..T };
            let expires = if col == 4 { now - 1 } else { now + 1000 };
            s.put(P, t, "jpeg", &[0u8; 100], EntryMeta { fetched_at: now, expires_at: expires }, u64::MAX);
        }
        // Use tile 0 so tile 1 becomes the least recently used fresh tile.
        let conn = s.conn();
        conn.execute("UPDATE tiles SET last_used = ?1 WHERE x = 0", params![(now + 10) as i64]).unwrap();
        conn.execute("UPDATE tiles SET last_used = ?1 WHERE x <> 0", params![now as i64]).unwrap();
        drop(conn);
        assert_eq!(s.enforce_limit(300, now), 2);
        let left: Vec<u32> = (0..5).filter(|c| s.get(P, TileId { col: *c, ..T }).is_some()).collect();
        assert!(!left.contains(&4), "the expired tile goes first: {left:?}");
        assert!(left.contains(&0), "the most recently used stays: {left:?}");
        assert_eq!(left.len(), 3);
        drop(s);
        let _ = std::fs::remove_dir_all(dir);
    }
}
