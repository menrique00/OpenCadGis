//! GEOCACHE: administration of the map tile cache.
//!
//! | Input | |
//! |---|---|
//! | `GEOCACHE` / `GEOCACHE ?` | size, tiles, expired tiles, limit, offline mode, per provider |
//! | `GEOCACHE CLEAR [ALL \| <provider id>]` | delete stored tiles |
//! | `GEOCACHE PURGE` | delete expired tiles |
//! | `GEOCACHE LIMIT <MB>` | disk budget (evicts at once if over) |
//! | `GEOCACHE OFFLINE [ON \| OFF]` | offline mode (toggles without argument) |

use super::{Message, OpenCADStudio};
use iced::Task;

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOCACHE"]
});

const MB: f64 = 1024.0 * 1024.0;

fn mb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / MB)
}

impl OpenCADStudio {
    pub(in crate::app) fn dispatch_geocache(&mut self, cmd: &str, _i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        if !verb.eq_ignore_ascii_case("GEOCACHE") {
            return None;
        }
        let mut words = rest.split_whitespace();
        let sub = words.next().map(str::to_ascii_uppercase).unwrap_or_default();
        let arg = words.next().map(str::to_string);
        match sub.as_str() {
            // Bare GEOCACHE opens the panel's Cache tab; `?` reports here.
            "" => self.open_geo_panel(crate::ui::window::geo_panel::Tab::Cache),
            "?" => self.report_geocache(),
            "OFFLINE" => {
                let settings = &mut self.geo.map.engine.settings;
                settings.offline = match arg.as_deref().map(str::to_ascii_uppercase).as_deref() {
                    Some("ON") => true,
                    Some("OFF") => false,
                    _ => !settings.offline,
                };
                let line = if settings.offline {
                    crate::tr!("geo-cache", "offline-on")
                } else {
                    crate::tr!("geo-cache", "offline-off")
                };
                self.command_line.push_info(&line);
                self.save_geocache_settings();
            }
            "LIMIT" => match arg.as_deref().and_then(|a| a.replace(',', ".").parse::<f64>().ok()) {
                Some(limit) if limit >= 1.0 && limit.is_finite() => {
                    let bytes = (limit * MB) as u64;
                    self.geo.map.engine.settings.max_bytes = bytes;
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(store) = crate::io::tile_cache::TileStore::global() {
                        store.enforce_limit(bytes, now_secs());
                    }
                    self.command_line
                        .push_info(&crate::tr!("geo-cache", "limit-set", mb = mb(bytes)));
                    self.save_geocache_settings();
                }
                _ => self.command_line.push_error(&crate::tr!("geo-cache", "invalid-limit")),
            },
            "CLEAR" => self.clear_geocache(arg.as_deref()),
            "PURGE" => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let removed = crate::io::tile_cache::TileStore::global()
                        .map_or(0, |s| s.purge_expired(now_secs()));
                    self.command_line
                        .push_info(&crate::tr!("geo-cache", "purged", count = removed.to_string()));
                }
                #[cfg(target_arch = "wasm32")]
                self.command_line.push_info(&crate::tr!("geo-cache", "unavailable-web"));
            }
            _ => self.command_line.push_info(&crate::tr!("geo-cache", "usage")),
        }
        Some(self.finish_dispatch(cmd))
    }

    fn save_geocache_settings(&mut self) {
        if let Err(e) = self.geo.map.engine.settings.save() {
            self.command_line
                .push_error(&crate::tr!("geo-cache", "not-saved", reason = e));
        }
    }

    fn report_geocache(&mut self) {
        let settings = self.geo.map.engine.settings;
        #[cfg(not(target_arch = "wasm32"))]
        {
            match crate::io::tile_cache::TileStore::global() {
                Some(store) => {
                    let stats = store.stats(now_secs());
                    self.command_line.push_info(&crate::tr!(
                        "geo-cache",
                        "report",
                        tiles = stats.tiles.to_string(),
                        mb = mb(stats.bytes),
                        limit = mb(settings.max_bytes),
                        expired = stats.expired.to_string()
                    ));
                    for (provider, tiles, bytes) in &stats.providers {
                        let id = provider.split('|').next().unwrap_or(provider);
                        self.command_line.push_info(&crate::tr!(
                            "geo-cache",
                            "report-provider",
                            provider = id.to_string(),
                            tiles = tiles.to_string(),
                            mb = mb(*bytes)
                        ));
                    }
                    self.command_line.push_info(&crate::tr!(
                        "geo-cache",
                        "report-path",
                        path = store.path().display().to_string()
                    ));
                }
                None => self.command_line.push_error(&crate::tr!("geo-cache", "unavailable")),
            }
        }
        #[cfg(target_arch = "wasm32")]
        self.command_line.push_info(&crate::tr!("geo-cache", "unavailable-web"));
        let (hits, downloads) = self.geo.map.engine.session_counters();
        self.command_line.push_info(&crate::tr!(
            "geo-cache",
            "report-session",
            hits = hits.to_string(),
            downloads = downloads.to_string()
        ));
        self.command_line.push_info(&if settings.offline {
            crate::tr!("geo-cache", "offline-on")
        } else {
            crate::tr!("geo-cache", "offline-off")
        });
    }

    fn clear_geocache(&mut self, which: Option<&str>) {
        let prefix = match which.map(str::trim) {
            None | Some("") => None,
            Some(all) if all.eq_ignore_ascii_case("ALL") => None,
            Some(id) => match self.geo.map.provider_by_id(id) {
                Some(p) => Some(format!("{}|", p.config.id)),
                None => {
                    self.command_line
                        .push_error(&crate::tr!("geo-cache", "unknown-provider", id = id.to_string()));
                    return;
                }
            },
        };
        #[cfg(not(target_arch = "wasm32"))]
        let removed = crate::io::tile_cache::TileStore::global().map_or(0, |s| s.clear(prefix.as_deref()));
        #[cfg(target_arch = "wasm32")]
        let removed = {
            let _ = &prefix;
            0usize
        };
        // Memory too, so the map is fetched again.
        self.reset_map_layers();
        self.command_line
            .push_info(&crate::tr!("geo-cache", "cleared", count = removed.to_string()));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> OpenCADStudio {
        let mut app = OpenCADStudio::new_for_test();
        app.automation_op(r#"{"op":"new"}"#);
        app
    }

    #[test]
    fn offline_mode_and_limit_are_set_from_the_command_line() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCACHE OFFLINE ON");
        assert!(app.geo.map.engine.settings.offline);
        let _ = app.dispatch_command("GEOCACHE OFFLINE");
        assert!(!app.geo.map.engine.settings.offline, "toggles");
        let _ = app.dispatch_command("GEOCACHE LIMIT 64");
        assert_eq!(app.geo.map.engine.settings.max_bytes, 64 * 1024 * 1024);
        let _ = app.dispatch_command("GEOCACHE LIMIT 0");
        assert_eq!(app.geo.map.engine.settings.max_bytes, 64 * 1024 * 1024, "refused");
    }

    #[test]
    fn report_and_errors() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCACHE ?");
        let h = app.command_line.history_plain_text();
        assert!(h.contains("MB"), "{h}");
        let _ = app.dispatch_command("GEOCACHE CLEAR nonsense.provider");
        assert!(app.command_line.history_plain_text().contains("nonsense.provider"));
        let _ = app.dispatch_command("GEOCACHE WHATEVER");
        assert!(app.command_line.history_plain_text().contains("GEOCACHE"));
    }
}
