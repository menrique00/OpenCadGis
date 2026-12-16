//! Map providers (GEOMAP): which tiled map service a drawing shows as its
//! background, and the Map Providers dialog.
//!
//! * `GEOMAP` opens the dialog (`ui::window::geo_map`).
//! * `GEOMAP AERIAL | ROAD | TOPO | HILLSHADE` picks the built-in ESRI map of
//!   that style and turns the background on; `GEOMAP <provider id>` picks
//!   any provider (`carto.voyager`, `esri.world_topo_map`, …);
//!   `GEOMAP ON | OFF | TOGGLE` switches it, starting on the default map
//!   ([`DEFAULT_PROVIDER`], CARTO Voyager) when none was chosen;
//!   `GEOMAP ?` reports.
//! * Access keys ([`read_keys`]): compiled into the program from the build
//!   environment (`OCS_CARTO_API_KEY`), overridable by the same variable at
//!   run time and by `geo_map_keys.json` in the user's config directory.
//!   Never in the source, the repository or the drawing.
//!
//! Service descriptions and tiles are fetched in the background
//! (`super::geo_map_tiles`); the rules (URLs, grids, attribution, validation) are
//! `ocs_geo::providers`. Drawing the tiles in the viewport is the map engine
//! (Phase 3); this module only keeps the per-drawing choice and lets the
//! user check a service.

use super::geo_crs::CrsSource;
use super::{Message, ModalKind, OpenCADStudio};
use crate::ui::window::geo_map::{GeoMapMsg, KindChoice, Note, ProviderRow, State};
use iced::Task;
use ocs_geo::crs::Transformer;
use ocs_geo::providers::{builtin_providers, validate_tile, MapStyle, Provider, ProviderConfig, ProviderKind, DEFAULT_PROVIDER};
use ocs_geo::tiles::TileId;
use rustc_hash::FxHashMap;

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOMAP"]
});

/// The user's custom providers, under the config directory.
const CUSTOM_FILE: &str = "geo_map_providers.json";
/// Access keys per provider id (`{"carto.voyager": "…"}`), under the config
/// directory. Kept apart from drawings, the repository and the tile cache.
const KEYS_FILE: &str = "geo_map_keys.json";
const DEFAULT_TEST_LEVEL: &str = "16";

#[derive(Debug, Clone, PartialEq)]
enum ConnStatus {
    Connecting,
    Connected,
    Failed(String),
}

pub(crate) struct MapState {
    /// Built-in providers, then the user's.
    providers: Vec<Provider>,
    status: FxHashMap<String, ConnStatus>,
    pub(crate) dialog: Option<State>,
    /// Tile engine state per drawing (`app::geo_map_engine`).
    pub(super) engine: super::geo_map_engine::MapEngine,
}

impl Default for MapState {
    fn default() -> Self {
        let keys = read_keys();
        let mut providers: Vec<Provider> = builtin_providers()
            .into_iter()
            .map(|mut c| {
                if let Some(k) = keys.get(&c.id) {
                    c.api_key = Some(k.clone());
                }
                c
            })
            .filter_map(|c| Provider::new(c).ok())
            .collect();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = crate::config::config_dir().map(|d| d.join(CUSTOM_FILE)) {
            if let Ok(json) = std::fs::read_to_string(&path) {
                match serde_json::from_str::<Vec<ProviderConfig>>(&json) {
                    Ok(configs) => providers.extend(configs.into_iter().filter_map(|mut c| {
                        c.builtin = false;
                        Provider::new(c).map_err(|e| log::warn!("ignoring map provider: {e}")).ok()
                    })),
                    Err(e) => log::warn!("ignoring {}: {e}", path.display()),
                }
            }
        }
        let status = providers
            .iter()
            .filter(|p| p.is_connected())
            .map(|p| (p.config.id.clone(), ConnStatus::Connected))
            .collect();
        Self {
            providers,
            status,
            dialog: None,
            engine: Default::default(),
        }
    }
}

impl MapState {
    pub(super) fn provider_by_id(&self, id: &str) -> Option<&Provider> {
        self.provider(id)
    }

    /// No request for this provider's description was ever made.
    pub(super) fn never_connected(&self, id: &str) -> bool {
        !self.status.contains_key(id)
    }

    fn provider(&self, id: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.config.id.eq_ignore_ascii_case(id))
    }

    fn provider_mut(&mut self, id: &str) -> Option<&mut Provider> {
        self.providers.iter_mut().find(|p| p.config.id.eq_ignore_ascii_case(id))
    }

    /// Stores a service description for offline starts (desktop).
    fn remember_service(&self, id: &str, body: &[u8]) {
        #[cfg(not(target_arch = "wasm32"))]
        if let (Some(store), Some(p)) = (crate::io::tile_cache::TileStore::global(), self.provider(id)) {
            store.put_service(&super::geo_map_engine::provider_cache_key(p), body);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (id, body);
    }

    /// Applies the stored description of provider `id`; `false` when none.
    fn apply_remembered_service(&mut self, id: &str) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(store) = crate::io::tile_cache::TileStore::global() else {
                return false;
            };
            let Some(key) = self.provider(id).map(super::geo_map_engine::provider_cache_key) else {
                return false;
            };
            let Some(body) = store.get_service(&key) else {
                return false;
            };
            self.provider_mut(id).is_some_and(|p| p.apply_metadata(&body).is_ok())
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = id;
            false
        }
    }

    fn save_custom(&self) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let custom: Vec<&ProviderConfig> = self
                .providers
                .iter()
                .filter(|p| !p.config.builtin)
                .map(|p| &p.config)
                .collect();
            let json = serde_json::to_string_pretty(&custom).map_err(|e| e.to_string())?;
            let path = crate::config::config_dir()
                .map(|d| d.join(CUSTOM_FILE))
                .ok_or_else(|| "no configuration directory".to_string())?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, json).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// Access keys of built-in providers: (provider id, environment variable).
///
/// The variable is read **when the program is compiled** (`option_env!`), so
/// a build made with it set carries the key and works on any computer, with
/// nothing to configure there. The key stays out of the source and the
/// repository: set it in the build environment, e.g. in a `.cargo/config.toml`
/// outside the repository (`[env] OCS_CARTO_API_KEY = "…"`). The same variable
/// set when the program runs overrides the compiled one (desktop).
const BUILTIN_KEYS: &[(&str, &str, Option<&str>)] =
    &[("carto.voyager", "OCS_CARTO_API_KEY", option_env!("OCS_CARTO_API_KEY"))];

/// Provider access keys, later sources winning: compiled into the program,
/// the environment variable at run time, then the user's `geo_map_keys.json`.
fn read_keys() -> FxHashMap<String, String> {
    let mut keys = FxHashMap::default();
    for (id, var, compiled) in BUILTIN_KEYS {
        #[cfg(not(target_arch = "wasm32"))]
        let runtime = std::env::var(var).ok();
        #[cfg(target_arch = "wasm32")]
        let runtime: Option<String> = {
            let _ = var;
            None
        };
        let usable = |k: &String| !k.trim().is_empty();
        if let Some(k) = runtime.filter(usable).or(compiled.map(str::to_string).filter(usable)) {
            keys.insert(id.to_string(), k.trim().to_string());
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = crate::config::config_dir().map(|d| d.join(KEYS_FILE)) {
        if let Ok(json) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<FxHashMap<String, String>>(&json) {
                Ok(user) => keys.extend(user.into_iter().filter(|(_, k)| !k.trim().is_empty())),
                Err(e) => log::warn!("ignoring {}: {e}", path.display()),
            }
        }
    }
    keys
}

fn parse_number(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse().ok()
}

fn yes_no(v: Option<bool>) -> String {
    match v {
        Some(true) => crate::tr!("geo-map", "yes"),
        Some(false) => crate::tr!("geo-map", "no"),
        None => crate::tr!("geo-map", "unknown"),
    }
}

/// A user id from a display name: `user.<lowercase, spaces → _>`.
fn custom_id(name: &str) -> String {
    let slug: String = name
        .trim()
        .chars()
        .map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    format!("user.{slug}")
}

impl OpenCADStudio {
    /// The background map of tab `i`: provider id and whether it is shown.
    pub(in crate::app) fn map_setting(&self, i: usize) -> (Option<String>, bool) {
        self.tabs
            .get(i)
            .map(|_| {
                let p = self.geo_project(i);
                (p.map_provider, p.map_on)
            })
            .unwrap_or((None, false))
    }

    fn set_map(&mut self, i: usize, provider: Option<String>, on: bool) {
        self.update_geo_project(i, "GEOMAP", |p| {
            if provider.is_some() {
                p.map_provider = provider;
            }
            p.map_on = on && p.map_provider.is_some();
        });
    }

    pub(in crate::app) fn provider_name(&self, id: &str) -> String {
        self.geo
            .map
            .provider(id)
            .map(|p| p.config.name.clone())
            .unwrap_or_else(|| id.to_string())
    }

    // ── Command ─────────────────────────────────────────────────────────

    pub(in crate::app) fn dispatch_geomap(&mut self, cmd: &str, i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        if !verb.eq_ignore_ascii_case("GEOMAP") {
            return None;
        }
        let rest = rest.trim();
        let style = match rest.to_ascii_uppercase().as_str() {
            "AERIAL" | "IMAGERY" => Some(MapStyle::Aerial),
            "ROAD" | "STREET" | "STREETS" => Some(MapStyle::Road),
            "TOPO" | "TOPOGRAPHIC" => Some(MapStyle::Topographic),
            "HILLSHADE" => Some(MapStyle::Hillshade),
            _ => None,
        };
        match rest.to_ascii_uppercase().as_str() {
            "" => {
                self.open_geo_map_dialog();
                return Some(self.finish_dispatch(cmd));
            }
            "?" => {
                let (provider, on) = self.map_setting(i);
                let line = match provider {
                    Some(id) if on => crate::tr!("geo-map", "cmd-current-on", name = self.provider_name(&id)),
                    Some(id) => crate::tr!("geo-map", "cmd-current-off", name = self.provider_name(&id)),
                    None => crate::tr!("geo-map", "cmd-none"),
                };
                self.command_line.push_info(&line);
            }
            "OFF" => {
                self.set_map(i, None, false);
                self.command_line.push_info(&crate::tr!("geo-map", "cmd-off"));
            }
            "TOGGLE" => {
                let (provider, on) = self.map_setting(i);
                if on {
                    self.set_map(i, None, false);
                    self.command_line.push_info(&crate::tr!("geo-map", "cmd-off"));
                } else {
                    let id = provider.unwrap_or_else(|| DEFAULT_PROVIDER.to_string());
                    self.set_map(i, Some(id.clone()), true);
                    self.report_map_on(i, &id);
                }
            }
            "REFRESH" => {
                // Drop the loaded tiles; the next tick plans and loads the
                // view again (from the disk cache while still fresh).
                self.reset_map_layers();
                self.command_line.push_info(&crate::tr!("geo-map", "cmd-refresh"));
            }
            r if r.starts_with("OPACITY") || r.starts_with("TRANSPARENCY") => {
                let value = rest.split_whitespace().nth(1).and_then(|v| v.replace(',', ".").trim_end_matches('%').parse::<f64>().ok());
                match value {
                    Some(v) if (0.0..=100.0).contains(&v) => {
                        // OPACITY is the map's opacity; TRANSPARENCY its complement.
                        let opacity = if r.starts_with("OPACITY") { v } else { 100.0 - v } / 100.0;
                        self.update_geo_project(i, "GEOMAP", |p| p.map_opacity = opacity);
                        self.command_line.push_info(&crate::tr!(
                            "geo-map",
                            "cmd-opacity",
                            percent = format!("{:.0}", opacity * 100.0)
                        ));
                    }
                    _ => self.command_line.push_error(&crate::tr!("geo-map", "cmd-opacity-usage")),
                }
            }
            "ON" => {
                let (provider, _) = self.map_setting(i);
                // ON with no provider yet starts on aerial imagery, as Civil 3D does.
                let id = provider.unwrap_or_else(|| DEFAULT_PROVIDER.to_string());
                self.set_map(i, Some(id.clone()), true);
                self.report_map_on(i, &id);
            }
            _ => {
                let id = match style {
                    Some(style) => self
                        .geo
                        .map
                        .providers
                        .iter()
                        .find(|p| p.config.builtin && p.config.style == style)
                        .map(|p| p.config.id.clone()),
                    None => self.geo.map.provider(rest).map(|p| p.config.id.clone()),
                };
                match id {
                    Some(id) => {
                        self.set_map(i, Some(id.clone()), true);
                        self.report_map_on(i, &id);
                    }
                    None => self
                        .command_line
                        .push_error(&crate::tr!("geo-map", "cmd-unknown", id = rest.to_string())),
                }
            }
        }
        Some(self.finish_dispatch(cmd))
    }

    fn report_map_on(&mut self, i: usize, id: &str) {
        self.command_line
            .push_info(&crate::tr!("geo-map", "cmd-on", name = self.provider_name(id)));
        if self.drawing_crs(i).1 == CrsSource::None {
            self.command_line.push_info(&crate::tr!("geo-map", "cmd-needs-crs"));
        }
    }

    // ── Dialog ──────────────────────────────────────────────────────────

    pub(in crate::app) fn open_geo_map_dialog(&mut self) {
        let mut state = self.geo.map.dialog.take().unwrap_or_default();
        if state.level.is_empty() {
            state.level = DEFAULT_TEST_LEVEL.to_string();
        }
        if state.custom_kind.is_none() {
            state.custom_kind = Some(KindChoice(ProviderKind::ArcGisMapServer));
        }
        // Test tile at the drawing's geographic location, when it has one.
        if state.lon.is_empty() && state.lat.is_empty() {
            if let Some(geo) = self.tabs[self.active_tab].scene.geo_data() {
                let r = geo.reference_point;
                if r.x.abs() <= 180.0 && r.y.abs() <= 90.0 && (r.x != 0.0 || r.y != 0.0) {
                    state.lon = format!("{}", r.x);
                    state.lat = format!("{}", r.y);
                }
            }
        }
        let (provider, _) = self.map_setting(self.active_tab);
        state.selected = provider.or(state.selected).or_else(|| {
            self.geo.map.providers.first().map(|p| p.config.id.clone())
        });
        self.geo.map.dialog = Some(state);
        self.refresh_geo_map_dialog();
        self.active_modal = Some(ModalKind::GeoMap);
        self.reset_modal_geometry();
    }

    pub(super) fn connect_provider_task(&mut self, id: &str) -> Task<Message> {
        self.connect_provider(id)
    }

    /// Starts reading the service description of provider `id`.
    fn connect_provider(&mut self, id: &str) -> Task<Message> {
        let Some(p) = self.geo.map.provider(id) else {
            return Task::none();
        };
        let Some(url) = p.metadata_url() else {
            // XYZ: the grid is the standard one, nothing to read.
            self.geo.map.status.insert(id.to_string(), ConnStatus::Connected);
            return Task::none();
        };
        // Offline mode: never touch the network; use the stored description.
        if self.geo.map.engine.settings.offline {
            let status = if self.geo.map.apply_remembered_service(id) {
                ConnStatus::Connected
            } else {
                ConnStatus::Failed(crate::tr!("geo-map", "offline-no-description"))
            };
            self.geo.map.status.insert(id.to_string(), status);
            return Task::none();
        }
        self.geo.map.status.insert(id.to_string(), ConnStatus::Connecting);
        let id = id.to_string();
        Task::perform(crate::app::geo_map_tiles::fetch(url), move |r| {
            Message::GeoMap(GeoMapMsg::Connected(id.clone(), r))
        })
    }

    pub(in crate::app) fn on_geo_map(&mut self, m: GeoMapMsg) -> Task<Message> {
        let i = self.active_tab;
        let mut task = Task::none();
        // Results of background requests land even with the dialog closed.
        if let GeoMapMsg::Connected(id, result) = &m {
            let status = match result {
                Ok(body) => match self.geo.map.provider_mut(id).map(|p| p.apply_metadata(body).map(|_| ())) {
                    Some(Ok(())) => {
                        self.geo.map.remember_service(id, body);
                        ConnStatus::Connected
                    }
                    Some(Err(e)) => ConnStatus::Failed(e.to_string()),
                    None => return Task::none(),
                },
                // No connection: the description read last time, if any.
                Err(e) => match self.geo.map.apply_remembered_service(id) {
                    true => ConnStatus::Connected,
                    false => ConnStatus::Failed(e.clone()),
                },
            };
            self.geo.map.status.insert(id.clone(), status);
        }
        let Some(mut state) = self.geo.map.dialog.take() else {
            return task;
        };
        match m {
            GeoMapMsg::Select(id) => {
                state.selected = Some(id);
                state.tile_note = None;
                state.tile_preview = None;
                state.connect_note = None;
            }
            GeoMapMsg::MapOn(on) => {
                let (provider, _) = self.map_setting(i);
                let provider = provider.or_else(|| state.selected.clone());
                self.set_map(i, provider, on);
            }
            GeoMapMsg::UseSelected => {
                if let Some(id) = state.selected.clone() {
                    self.set_map(i, Some(id), true);
                }
            }
            GeoMapMsg::Connect => {
                if let Some(id) = state.selected.clone() {
                    state.connect_note = None;
                    task = self.connect_provider(&id);
                }
            }
            GeoMapMsg::Connected(id, _) => {
                if state.selected.as_deref() == Some(id.as_str()) {
                    state.connect_note = match self.geo.map.status.get(&id) {
                        Some(ConnStatus::Connected) => Some(Note {
                            ok: true,
                            text: crate::tr!("geo-map", "connected"),
                        }),
                        Some(ConnStatus::Failed(e)) => Some(Note {
                            ok: false,
                            text: crate::tr!("geo-map", "connect-failed", reason = e.clone()),
                        }),
                        _ => None,
                    };
                }
            }
            GeoMapMsg::Lon(s) => state.lon = s,
            GeoMapMsg::Lat(s) => state.lat = s,
            GeoMapMsg::Level(s) => state.level = s,
            GeoMapMsg::TestTile => match self.test_tile_request(&state) {
                Ok((id, tile, url)) => {
                    state.tile_loading = true;
                    state.tile_note = None;
                    state.tile_preview = None;
                    let label = format!("{}/{}/{}", tile.level, tile.row, tile.col);
                    task = Task::perform(crate::app::geo_map_tiles::fetch(url), move |r| {
                        Message::GeoMap(GeoMapMsg::TileLoaded(id.clone(), label.clone(), r))
                    });
                }
                Err(text) => state.tile_note = Some(Note { ok: false, text }),
            },
            GeoMapMsg::TileLoaded(id, label, result) => {
                state.tile_loading = false;
                if state.selected.as_deref() == Some(id.as_str()) {
                    match result.and_then(|bytes| {
                        validate_tile(&bytes)
                            .map(|format| (format, bytes))
                            .map_err(|e| e.to_string())
                    }) {
                        Ok((format, bytes)) => {
                            state.tile_note = Some(Note {
                                ok: true,
                                text: crate::tr!(
                                    "geo-map",
                                    "tile-ok",
                                    tile = label,
                                    format = format!("{format:?}").to_uppercase(),
                                    bytes = bytes.len().to_string()
                                ),
                            });
                            state.tile_preview = Some(iced::widget::image::Handle::from_bytes(bytes));
                        }
                        Err(e) => {
                            state.tile_note = Some(Note {
                                ok: false,
                                text: crate::tr!("geo-map", "tile-failed", tile = label, reason = e),
                            })
                        }
                    }
                }
            }
            GeoMapMsg::CustomName(s) => state.custom_name = s,
            GeoMapMsg::CustomUrl(s) => state.custom_url = s,
            GeoMapMsg::CustomKind(k) => state.custom_kind = Some(k),
            GeoMapMsg::AddCustom => {
                let name = state.custom_name.trim().to_string();
                let id = custom_id(&name);
                let kind = state.custom_kind.map(|k| k.0).unwrap_or(ProviderKind::ArcGisMapServer);
                let result = if name.is_empty() {
                    Err(crate::tr!("geo-map", "name-required"))
                } else if self.geo.map.provider(&id).is_some_and(|p| p.config.builtin) {
                    Err(crate::tr!("geo-map", "name-taken"))
                } else {
                    Provider::new(ProviderConfig {
                        id: id.clone(),
                        name: name.clone(),
                        kind,
                        url: state.custom_url.trim().to_string(),
                        style: MapStyle::Other,
                        attribution: None,
                        max_level: None,
                        builtin: false,
                        api_key: None,
                    })
                    .map_err(|e| e.to_string())
                };
                state.custom_note = Some(match result {
                    Ok(provider) => {
                        self.geo.map.providers.retain(|p| !p.config.id.eq_ignore_ascii_case(&id));
                        if provider.is_connected() {
                            self.geo.map.status.insert(id.clone(), ConnStatus::Connected);
                        } else {
                            self.geo.map.status.remove(&id);
                        }
                        self.geo.map.providers.push(provider);
                        state.selected = Some(id.clone());
                        state.custom_name.clear();
                        state.custom_url.clear();
                        match self.geo.map.save_custom() {
                            Ok(()) => Note {
                                ok: true,
                                text: crate::tr!("geo-map", "custom-added", name = name),
                            },
                            Err(e) => Note {
                                ok: false,
                                text: crate::tr!("geo-map", "custom-not-saved", reason = e),
                            },
                        }
                    }
                    Err(text) => Note { ok: false, text },
                });
            }
            GeoMapMsg::RemoveCustom => {
                if let Some(id) = state.selected.clone() {
                    let before = self.geo.map.providers.len();
                    self.geo
                        .map
                        .providers
                        .retain(|p| p.config.builtin || !p.config.id.eq_ignore_ascii_case(&id));
                    if self.geo.map.providers.len() != before {
                        self.geo.map.status.remove(&id);
                        if self.map_setting(i).0.as_deref() == Some(id.as_str()) {
                            self.update_geo_project(i, "GEOMAP", |p| {
                                p.map_provider = None;
                                p.map_on = false;
                            });
                        }
                        state.selected = self.geo.map.providers.first().map(|p| p.config.id.clone());
                        state.custom_note = Some(match self.geo.map.save_custom() {
                            Ok(()) => Note {
                                ok: true,
                                text: crate::tr!("geo-map", "custom-removed", id = id),
                            },
                            Err(e) => Note {
                                ok: false,
                                text: crate::tr!("geo-map", "custom-not-saved", reason = e),
                            },
                        });
                    }
                }
            }
        }
        self.geo.map.dialog = Some(state);
        self.refresh_geo_map_dialog();
        // A selected provider that was never read is read at once.
        if let Some(id) = self.geo.map.dialog.as_ref().and_then(|s| s.selected.clone()) {
            if !self.geo.map.status.contains_key(&id) {
                return Task::batch([task, self.connect_provider(&id)]);
            }
        }
        task
    }

    /// Provider id, tile and URL for the test download, or why not.
    fn test_tile_request(&self, state: &State) -> Result<(String, TileId, String), String> {
        let id = state.selected.clone().ok_or_else(|| crate::tr!("geo-map", "select-provider"))?;
        let provider = self.geo.map.provider(&id).ok_or_else(|| crate::tr!("geo-map", "select-provider"))?;
        let grid = provider.grid().ok_or_else(|| crate::tr!("geo-map", "not-connected"))?;
        let (lon, lat) = parse_number(&state.lon)
            .zip(parse_number(&state.lat))
            .ok_or_else(|| crate::tr!("geo-map", "invalid-number"))?;
        let level: u32 = state
            .level
            .trim()
            .parse()
            .map_err(|_| crate::tr!("geo-map", "invalid-number"))?;
        let catalog = &self.geo.catalog;
        let to_grid = catalog
            .by_epsg(grid.crs_epsg)
            .ok_or_else(|| crate::tr!("geo-map", "grid-crs-unknown", epsg = grid.crs_epsg.to_string()))
            .and_then(|grid_crs| {
                let wgs84 = catalog.by_epsg(4326).expect("EPSG:4326 is built in");
                Transformer::new(&wgs84, &grid_crs).map_err(|e| e.to_string())
            })?;
        let (x, y) = to_grid.transform(lon, lat).map_err(|e| e.to_string())?;
        let tile = grid.tile_at(level, x, y).ok_or_else(|| {
            crate::tr!(
                "geo-map",
                "level-range",
                min = grid.min_level().unwrap_or(0).to_string(),
                max = grid.max_level().unwrap_or(0).to_string()
            )
        })?;
        let url = provider.tile_url(tile).map_err(|e| e.to_string())?;
        Ok((id, tile, url))
    }

    fn refresh_geo_map_dialog(&mut self) {
        let i = self.active_tab;
        let (active, on) = self.map_setting(i);
        let Some(mut state) = self.geo.map.dialog.take() else {
            return;
        };
        state.map_on = on;
        state.active_label = active
            .as_deref()
            .map(|id| self.provider_name(id))
            .unwrap_or_else(|| crate::tr!("geo-map", "none"));

        let map = &self.geo.map;
        state.rows = map
            .providers
            .iter()
            .map(|p| ProviderRow {
                id: p.config.id.clone(),
                name: p.config.name.clone(),
                status: match map.status.get(&p.config.id) {
                    Some(ConnStatus::Connected) => "●".into(),
                    Some(ConnStatus::Connecting) => "…".into(),
                    Some(ConnStatus::Failed(_)) => "✕".into(),
                    None => String::new(),
                },
                active: active.as_deref() == Some(p.config.id.as_str()),
            })
            .collect();

        let selected = state.selected.as_deref().and_then(|id| map.provider(id));
        state.selected_builtin = selected.is_some_and(|p| p.config.builtin);
        state.selected_connected = selected.is_some_and(Provider::is_connected);
        state.connecting = selected
            .and_then(|p| map.status.get(&p.config.id))
            .is_some_and(|s| *s == ConnStatus::Connecting);
        state.attribution = selected
            .filter(|p| p.is_connected())
            .map(Provider::attribution)
            .unwrap_or_default();
        state.details = selected.map(|p| self.provider_details(p)).unwrap_or_default();
        if state.connect_note.is_none() {
            if let Some(ConnStatus::Failed(e)) = selected.and_then(|p| map.status.get(&p.config.id)) {
                state.connect_note = Some(Note {
                    ok: false,
                    text: crate::tr!("geo-map", "connect-failed", reason = e.clone()),
                });
            }
        }
        self.geo.map.dialog = Some(state);
    }

    fn provider_details(&self, p: &Provider) -> Vec<(String, String)> {
        let mut rows = vec![
            (crate::tr!("geo-map", "kind"), p.config.kind.label().to_string()),
            ("URL".to_string(), p.config.url.clone()),
        ];
        let Some(info) = p.info() else {
            rows.push((crate::tr!("geo-map", "status"), crate::tr!("geo-map", "not-connected")));
            return rows;
        };
        let g = &info.grid;
        if !info.title.is_empty() {
            rows.push((crate::tr!("geo-map", "service"), info.title.clone()));
        }
        let crs = self
            .geo
            .catalog
            .by_epsg(g.crs_epsg)
            .map(|d| format!("EPSG:{} — {}", g.crs_epsg, d.name))
            .unwrap_or_else(|| format!("EPSG:{}", g.crs_epsg));
        rows.push((crate::tr!("geo-map", "crs"), crs));
        rows.push((
            crate::tr!("geo-map", "tile-size"),
            format!("{} × {} px", g.tile_width, g.tile_height),
        ));
        if let (Some(min), Some(max), Some(finest)) = (g.min_level(), g.max_level(), g.lods.last()) {
            rows.push((
                crate::tr!("geo-map", "levels"),
                crate::tr!(
                    "geo-map",
                    "levels-value",
                    min = min.to_string(),
                    max = max.to_string(),
                    resolution = format!("{:.4}", finest.resolution)
                ),
            ));
        }
        rows.push((crate::tr!("geo-map", "origin"), format!("{:.3}, {:.3}", g.origin.0, g.origin.1)));
        if let Some(e) = &info.full_extent {
            rows.push((
                crate::tr!("geo-map", "extent"),
                format!("{:.0}, {:.0} — {:.0}, {:.0}", e.xmin, e.ymin, e.xmax, e.ymax),
            ));
        }
        rows.push((crate::tr!("geo-map", "export-allowed"), yes_no(info.export_tiles_allowed)));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::window::geo_map::GeoMapMsg as M;

    const IMAGERY: &[u8] = include_bytes!("../../crates/ocs_geo/tests/fixtures/World_Imagery.json");
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0];

    fn fresh() -> OpenCADStudio {
        let mut app = OpenCADStudio::new_for_test();
        app.automation_op(r#"{"op":"new"}"#);
        app
    }

    fn dialog(app: &OpenCADStudio) -> &State {
        app.geo.map.dialog.as_ref().expect("GEOMAP dialog open")
    }

    #[test]
    fn carto_key_sources_and_precedence() {
        // Tests read no user file (temporary config dir); the variable set
        // at run time wins over the compiled key.
        let saved = std::env::var("OCS_CARTO_API_KEY").ok();
        std::env::set_var("OCS_CARTO_API_KEY", " k-run ");
        assert_eq!(read_keys().get("carto.voyager").map(String::as_str), Some("k-run"));
        std::env::set_var("OCS_CARTO_API_KEY", "");
        let compiled = option_env!("OCS_CARTO_API_KEY").map(str::trim).filter(|k| !k.is_empty());
        assert_eq!(read_keys().get("carto.voyager").map(String::as_str), compiled);
        match saved {
            Some(v) => std::env::set_var("OCS_CARTO_API_KEY", v),
            None => std::env::remove_var("OCS_CARTO_API_KEY"),
        }
    }

    #[test]
    fn the_four_esri_providers_are_listed() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOMAP");
        assert_eq!(app.active_modal, Some(ModalKind::GeoMap));
        let ids: Vec<&str> = dialog(&app).rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            &ids[..4],
            ["esri.world_imagery", "esri.world_street_map", "esri.world_topo_map", "esri.world_hillshade"]
        );
        assert!(!dialog(&app).map_on);
    }

    #[test]
    fn command_switches_aerial_road_and_off() {
        let mut app = fresh();
        assert_eq!(app.map_setting(app.active_tab), (None, false));
        let _ = app.dispatch_command("GEOMAP AERIAL");
        assert_eq!(app.map_setting(app.active_tab), (Some("esri.world_imagery".into()), true));
        let _ = app.dispatch_command("GEOMAP ROAD");
        assert_eq!(app.map_setting(app.active_tab), (Some("esri.world_street_map".into()), true));
        let _ = app.dispatch_command("GEOMAP OFF");
        assert_eq!(app.map_setting(app.active_tab), (Some("esri.world_street_map".into()), false));
        let _ = app.dispatch_command("GEOMAP ON");
        assert!(app.map_setting(app.active_tab).1);
        let _ = app.dispatch_command("GEOMAP carto.voyager");
        assert_eq!(app.map_setting(app.active_tab).0.as_deref(), Some("carto.voyager"));
        let _ = app.dispatch_command("GEOMAP esri.world_hillshade");
        assert_eq!(app.map_setting(app.active_tab).0.as_deref(), Some("esri.world_hillshade"));
        let _ = app.dispatch_command("GEOMAP nonsense");
        assert_eq!(app.map_setting(app.active_tab).0.as_deref(), Some("esri.world_hillshade"));
        // A new document in the tab forgets the map choice, like the CRS.
        app.automation_op(r#"{"op":"new"}"#);
        assert_eq!(app.map_setting(app.active_tab), (None, false));
    }

    #[test]
    fn metadata_arrival_connects_and_fills_the_details() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOMAP");
        let id = "esri.world_imagery".to_string();
        let _ = app.on_geo_map(M::Select(id.clone()));
        let _ = app.on_geo_map(M::Connected(id.clone(), Ok(IMAGERY.to_vec())));
        let d = dialog(&app);
        assert!(d.selected_connected);
        assert!(d.connect_note.as_ref().is_some_and(|n| n.ok));
        assert!(d.attribution.contains("Esri"), "{}", d.attribution);
        assert!(d.details.iter().any(|(_, v)| v.starts_with("EPSG:3857")), "{:?}", d.details);
        assert!(d.details.iter().any(|(_, v)| v.contains("256 × 256")));
        assert_eq!(d.rows[0].status, "●");

        // A failed request is reported, not hidden.
        let _ = app.on_geo_map(M::Select("esri.world_street_map".into()));
        let _ = app.on_geo_map(M::Connected("esri.world_street_map".into(), Err("HTTP 503".into())));
        let d = dialog(&app);
        assert!(d.connect_note.as_ref().is_some_and(|n| !n.ok && n.text.contains("503")));
        assert_eq!(d.rows[1].status, "✕");
    }

    #[test]
    fn test_tile_targets_boca_del_rio_and_validates_the_answer() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOMAP");
        let id = "esri.world_imagery".to_string();
        let _ = app.on_geo_map(M::Select(id.clone()));
        let _ = app.on_geo_map(M::Connected(id.clone(), Ok(IMAGERY.to_vec())));
        let _ = app.on_geo_map(M::Lon("-96.14".into()));
        let _ = app.on_geo_map(M::Lat("19.13".into()));
        let _ = app.on_geo_map(M::Level("16".into()));
        let (_, tile, url) = app.test_tile_request(dialog(&app)).unwrap();
        assert_eq!(tile, TileId { level: 16, row: 29218, col: 15266 });
        assert!(url.ends_with("/World_Imagery/MapServer/tile/16/29218/15266"), "{url}");

        let _ = app.on_geo_map(M::TestTile);
        assert!(dialog(&app).tile_loading);
        let _ = app.on_geo_map(M::TileLoaded(id.clone(), "16/29218/15266".into(), Ok(JPEG.to_vec())));
        let d = dialog(&app);
        assert!(!d.tile_loading);
        assert!(d.tile_note.as_ref().is_some_and(|n| n.ok && n.text.contains("JPEG")), "{:?}", d.tile_note);
        assert!(d.tile_preview.is_some());

        // An ArcGIS error document with HTTP 200 is not an image.
        let err = br#"{"error":{"code":404,"message":"Not Found"}}"#.to_vec();
        let _ = app.on_geo_map(M::TileLoaded(id.clone(), "16/0/0".into(), Ok(err)));
        assert!(dialog(&app).tile_note.as_ref().is_some_and(|n| !n.ok));

        // Out-of-range level and bad numbers are explained.
        let _ = app.on_geo_map(M::Level("40".into()));
        assert!(app.test_tile_request(dialog(&app)).is_err());
        let _ = app.on_geo_map(M::Lat("abc".into()));
        assert!(app.test_tile_request(dialog(&app)).is_err());
    }

    #[test]
    fn custom_providers_add_and_remove() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOMAP");
        // Bad URL for the kind.
        let _ = app.on_geo_map(M::CustomName("Mi servidor".into()));
        let _ = app.on_geo_map(M::CustomUrl("https://example.com/ImageServer".into()));
        let _ = app.on_geo_map(M::AddCustom);
        assert!(dialog(&app).custom_note.as_ref().is_some_and(|n| !n.ok));

        // An XYZ template is connected at once (standard grid).
        let _ = app.on_geo_map(M::CustomKind(KindChoice(ProviderKind::Xyz)));
        let _ = app.on_geo_map(M::CustomUrl("https://tiles.example.com/{z}/{x}/{y}.png".into()));
        let _ = app.on_geo_map(M::AddCustom);
        assert!(dialog(&app).custom_note.as_ref().is_some_and(|n| n.ok), "{:?}", dialog(&app).custom_note);
        assert_eq!(dialog(&app).selected.as_deref(), Some("user.mi_servidor"));
        assert!(dialog(&app).selected_connected);

        let _ = app.on_geo_map(M::UseSelected);
        assert_eq!(app.map_setting(app.active_tab), (Some("user.mi_servidor".into()), true));
        let _ = app.on_geo_map(M::RemoveCustom);
        assert!(app.geo.map.provider("user.mi_servidor").is_none());
        assert_eq!(app.map_setting(app.active_tab), (None, false));

        // Built-in providers cannot be removed.
        let _ = app.on_geo_map(M::Select("esri.world_imagery".into()));
        let _ = app.on_geo_map(M::RemoveCustom);
        assert!(app.geo.map.provider("esri.world_imagery").is_some());
    }
}
