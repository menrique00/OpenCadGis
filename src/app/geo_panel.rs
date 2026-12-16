//! GEOSPATIAL panel: layers (map, rasters, GIS layers), tile cache and
//! geolocation in one dialog (`src/ui/window/geo_panel.rs`).
//!
//! | Command | Opens |
//! |---|---|
//! | `GEOLAYERS` | the panel on its Layers tab |
//! | `GEOCACHE` (no argument) | the Cache tab (`GEOCACHE ?` still reports on the command line) |
//! | `GEOLOCATE` | the Geolocation tab; `GEOLOCATE lon lat [size]` centres the view directly |
//!
//! The panel drives the existing commands where there is one (`GEOMAP`,
//! `GEOCACHE`, `GEOZOOM`, `DRAWORDER`), so its actions also appear on the
//! command line and behave exactly as typed. Layer and raster changes are
//! undoable edits of the drawing.

use super::{Message, ModalKind, OpenCADStudio};
use crate::ui::window::geo_panel::{CacheInfo, GeoPanelMsg, LayerRow, MapRow, RasterRow, Tab};
use document::EntityType;
use iced::Task;
use ocs_geo::crs::{utm_zone, Hemisphere, Transformer, UtmZone};

inventory::submit!(crate::command::CommandRegistration {
    names: &["GEOLAYERS", "GEOLOCATE"]
});

/// Layers that hold geospatial content: imported GIS data, the coordinate
/// grid and georeferenced rasters.
fn is_geo_layer(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n.starts_with("GIS-") || n.starts_with("GEO-")
}

/// `14N`, `14 S`, `14` (north) → zone.
pub(crate) fn parse_zone(s: &str) -> Option<UtmZone> {
    let s = s.trim().to_ascii_uppercase();
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    let zone: u8 = digits.parse().ok()?;
    let hemi = match s[digits.len()..].trim() {
        "" | "N" => Hemisphere::North,
        "S" => Hemisphere::South,
        _ => return None,
    };
    UtmZone::new(zone, hemi)
}

fn num(s: &str) -> Option<f64> {
    s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

impl OpenCADStudio {
    pub(in crate::app) fn dispatch_geo_panel(&mut self, cmd: &str, i: usize) -> Option<Task<Message>> {
        let cmd = cmd.trim();
        let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
        match verb.to_ascii_uppercase().as_str() {
            "GEOLAYERS" => self.open_geo_panel(Tab::Layers),
            "GEOLOCATE" => {
                let w: Vec<&str> = rest.split_whitespace().collect();
                if w.len() >= 2 {
                    return Some(self.dispatch_command(&format!("GEOZOOM {}", w.join(" "))));
                }
                self.open_geo_panel(Tab::Locate)
            }
            _ => return None,
        }
        let _ = i;
        Some(self.finish_dispatch(cmd))
    }

    pub(in crate::app) fn open_geo_panel(&mut self, tab: Tab) {
        let mut state = self.geo.panel.take().unwrap_or_default();
        state.tab = tab;
        if state.size.is_empty() {
            state.size = "600".into();
        }
        if state.limit_input.is_empty() {
            state.limit_input = format!("{:.0}", self.geo.map.engine.settings.max_bytes as f64 / (1024.0 * 1024.0));
        }
        self.geo.panel = Some(state);
        self.refresh_geo_panel();
        self.active_modal = Some(ModalKind::GeoPanel);
    }

    /// Rebuilds the panel's lists and figures from the drawing; keeps what
    /// the user is typing.
    pub(in crate::app) fn refresh_geo_panel(&mut self) {
        let Some(mut state) = self.geo.panel.take() else {
            return;
        };
        let i = self.active_tab;
        let native = self.drawing_crs(i).0;
        state.crs = native.as_ref().map(|d| format!("{} — {}", d.id, d.name)).unwrap_or_default();

        // Background map.
        let (provider, on) = self.map_setting(i);
        state.has_map = provider.is_some();
        state.map = MapRow {
            provider: provider.as_deref().map(|p| self.provider_name(p)).unwrap_or_default(),
            visible: on,
            opacity: (self.geo_project(i).map_opacity * 100.0).round() as f32,
        };

        // Rasters and GIS layers, from model space.
        let scene = &self.tabs[i].scene;
        let handles = scene
            .session.document
            .block_records
            .get("*Model_Space")
            .map(|r| r.entity_handles.clone())
            .unwrap_or_default();
        let mut rasters = Vec::new();
        let mut counts: Vec<(String, usize)> = Vec::new();
        for h in handles {
            let Some(e) = scene.session.document.get_entity(h) else {
                continue;
            };
            if let EntityType::RasterImage(img) = e {
                let name = std::path::Path::new(&img.file_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&img.file_path)
                    .to_string();
                rasters.push(RasterRow {
                    handle: h.value(),
                    name,
                    visible: !img.common.invisible,
                    fade: img.fade.min(100) as f32,
                });
            }
            let c = e.common();
            let geo = is_geo_layer(&c.layer)
                || c.extended_data.get_record(super::geo_gis::GIS_APP).is_some()
                || c.extended_data.get_record(super::geo_tools::GRID_APP).is_some();
            if geo {
                match counts.iter_mut().find(|(n, _)| *n == c.layer) {
                    Some(entry) => entry.1 += 1,
                    None => counts.push((c.layer.clone(), 1)),
                }
            }
        }
        state.rasters = rasters;
        counts.sort();
        state.layers = counts
            .into_iter()
            .map(|(name, objects)| {
                let layer = scene.session.document.layers.get(&name);
                LayerRow {
                    visible: layer.is_none_or(|l| !l.flags.off && !l.flags.frozen),
                    transparency: layer.map_or(0.0, |l| (l.transparency.as_percent() * 100.0).round() as f32),
                    name,
                    objects,
                }
            })
            .collect();

        // Cache.
        state.offline = self.geo.map.engine.settings.offline;
        state.cache = self.geo_cache_info();

        // View centre.
        state.centre = String::new();
        if let (Some(native), Some(wgs)) = (&native, self.geo.catalog.by_epsg(4326)) {
            let t = self.tabs[i].scene.view_state.camera.borrow().target;
            if let Ok((lon, lat)) = Transformer::new(native, &wgs).and_then(|tr| tr.transform(t.x, t.y)) {
                state.centre = format!("{lon:.6}, {lat:.6}");
                if let Ok(z) = utm_zone(lon, lat) {
                    state.centre += &format!("  (UTM {})", z.label());
                }
            }
        }
        self.geo.panel = Some(state);
    }

    fn geo_cache_info(&self) -> CacheInfo {
        const MB: f64 = 1024.0 * 1024.0;
        let mb = |b: u64| format!("{:.1} MB", b as f64 / MB);
        let (hits, downloads) = self.geo.map.engine.session_counters();
        let mut info = CacheInfo {
            limit: mb(self.geo.map.engine.settings.max_bytes),
            session: crate::tr!(
                "geo-cache",
                "report-session",
                hits = hits.to_string(),
                downloads = downloads.to_string()
            ),
            ..Default::default()
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = crate::io::tile_cache::TileStore::global() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let stats = store.stats(now);
            info.available = true;
            info.tiles = stats.tiles.to_string();
            info.size = mb(stats.bytes);
            info.expired = stats.expired.to_string();
            info.path = store.path().display().to_string();
            info.providers = stats
                .providers
                .iter()
                .map(|(p, t, b)| (p.split('|').next().unwrap_or(p).to_string(), t.to_string(), mb(*b)))
                .collect();
        }
        info
    }

    /// One raster edit as an undo step, repainted.
    fn edit_raster(&mut self, h: u64, label: &'static str, f: impl FnOnce(&mut document::entities::RasterImage)) {
        let i = self.active_tab;
        let handle = document::Handle::new(h);
        if !matches!(self.tabs[i].scene.session.document.get_entity(handle), Some(EntityType::RasterImage(_))) {
            return;
        }
        self.push_undo_snapshot(i, label);
        if let Some(EntityType::RasterImage(img)) = self.tabs[i].scene.session.document.get_entity_mut(handle) {
            f(img);
        }
        self.tabs[i].scene.reseed_derived_caches(handle);
        self.tabs[i].scene.bump_entities(&[(handle, crate::scene::ChangeKind::Modified)]);
        self.tabs[i].dirty = true;
    }

    fn panel_note(&mut self, ok: bool, text: String) {
        if let Some(s) = &mut self.geo.panel {
            s.note = Some((ok, text));
        }
    }

    fn go_to(&mut self, lon: f64, lat: f64) -> Task<Message> {
        let size = self.geo.panel.as_ref().and_then(|s| num(&s.size)).filter(|v| *v > 0.0).unwrap_or(600.0);
        let task = self.dispatch_command(&format!("GEOZOOM {lon} {lat} {size}"));
        let line = crate::tr!("geo-panel", "centred", lon = format!("{lon:.6}"), lat = format!("{lat:.6}"));
        self.panel_note(true, line);
        task
    }

    pub(in crate::app) fn on_geo_panel(&mut self, m: GeoPanelMsg) -> Task<Message> {
        let i = self.active_tab;
        let Some(state) = self.geo.panel.as_mut() else {
            return Task::none();
        };
        // Typing and live slider values only change the panel.
        match &m {
            GeoPanelMsg::Tab(t) => state.tab = *t,
            GeoPanelMsg::MapOpacity(v) => state.map.opacity = *v,
            GeoPanelMsg::RasterFade(h, v) => {
                if let Some(r) = state.rasters.iter_mut().find(|r| r.handle == *h) {
                    r.fade = *v;
                }
            }
            GeoPanelMsg::LayerTransparency(n, v) => {
                if let Some(l) = state.layers.iter_mut().find(|l| l.name == *n) {
                    l.transparency = *v;
                }
            }
            GeoPanelMsg::Limit(s) => state.limit_input = s.clone(),
            GeoPanelMsg::Lon(s) => state.lon = s.clone(),
            GeoPanelMsg::Lat(s) => state.lat = s.clone(),
            GeoPanelMsg::East(s) => state.east = s.clone(),
            GeoPanelMsg::North(s) => state.north = s.clone(),
            GeoPanelMsg::Zone(s) => state.zone = s.clone(),
            GeoPanelMsg::Size(s) => state.size = s.clone(),
            _ => {}
        }
        let s = state.clone();
        let mut task = Task::none();
        match m {
            GeoPanelMsg::Tab(_)
            | GeoPanelMsg::MapOpacity(_)
            | GeoPanelMsg::RasterFade(..)
            | GeoPanelMsg::LayerTransparency(..)
            | GeoPanelMsg::Limit(_)
            | GeoPanelMsg::Lon(_)
            | GeoPanelMsg::Lat(_)
            | GeoPanelMsg::East(_)
            | GeoPanelMsg::North(_)
            | GeoPanelMsg::Zone(_)
            | GeoPanelMsg::Size(_) => {
                if matches!(m, GeoPanelMsg::Tab(_)) {
                    self.refresh_geo_panel();
                }
                return Task::none();
            }
            GeoPanelMsg::MapVisible(on) => {
                task = self.dispatch_command(if on { "GEOMAP ON" } else { "GEOMAP OFF" });
            }
            GeoPanelMsg::MapOpacityDone => {
                let v = s.map.opacity;
                task = self.dispatch_command(&format!("GEOMAP OPACITY {v:.0}"));
            }
            GeoPanelMsg::OpenProviders => {
                self.geo.panel = None;
                self.open_geo_map_dialog();
                return Task::none();
            }
            GeoPanelMsg::OpenCrs => {
                self.geo.panel = None;
                self.open_geo_crs_dialog();
                return Task::none();
            }
            GeoPanelMsg::RasterVisible(h, v) => self.edit_raster(h, "GEOLAYERS", |img| img.common.invisible = !v),
            GeoPanelMsg::RasterFadeDone(h) => {
                let fade = s.rasters.iter().find(|r| r.handle == h).map(|r| r.fade.round().clamp(0.0, 100.0) as u8);
                if let Some(fade) = fade {
                    self.edit_raster(h, "GEOLAYERS", |img| img.fade = fade);
                }
            }
            GeoPanelMsg::RasterFront(h) | GeoPanelMsg::RasterBack(h) => {
                let front = matches!(m, GeoPanelMsg::RasterFront(_));
                self.tabs[i].scene.select_entity(document::Handle::new(h), true);
                task = self.dispatch_command(if front { "DRAWORDER_FRONT" } else { "DRAWORDER_BACK" });
                self.tabs[i].scene.session.deselect_all();
            }
            GeoPanelMsg::LayerVisible(name, v) => {
                self.edit_layers(i, "GEOLAYERS", std::slice::from_ref(&name), |l| l.flags.off = !v);
            }
            GeoPanelMsg::LayerTransparencyDone(name) => {
                let pct = s.layers.iter().find(|l| l.name == name).map(|l| l.transparency).unwrap_or(0.0);
                let t = document::types::Transparency::from_percent(pct as f64 / 100.0);
                self.edit_layers(i, "GEOLAYERS", std::slice::from_ref(&name), |l| l.transparency = t);
            }
            GeoPanelMsg::Offline(on) => {
                task = self.dispatch_command(if on { "GEOCACHE OFFLINE ON" } else { "GEOCACHE OFFLINE OFF" });
            }
            GeoPanelMsg::ApplyLimit => {
                let limit = s.limit_input.clone();
                task = self.dispatch_command(&format!("GEOCACHE LIMIT {limit}"));
            }
            GeoPanelMsg::Clear => task = self.dispatch_command("GEOCACHE CLEAR"),
            GeoPanelMsg::Purge => task = self.dispatch_command("GEOCACHE PURGE"),
            GeoPanelMsg::GoLonLat => match (num(&s.lon), num(&s.lat)) {
                (Some(lon), Some(lat)) if lon.abs() <= 180.0 && lat.abs() <= 90.0 => task = self.go_to(lon, lat),
                _ => self.panel_note(false, crate::tr!("geo-panel", "bad-lonlat")),
            },
            GeoPanelMsg::GoUtm => {
                let parsed = (num(&s.east), num(&s.north), parse_zone(&s.zone));
                let ll = match parsed {
                    (Some(e), Some(n), Some(z)) => self
                        .geo
                        .catalog
                        .by_epsg(4326)
                        .and_then(|wgs| Transformer::new(&z.crs_def(), &wgs).and_then(|t| t.transform(e, n)).ok()),
                    _ => None,
                };
                match ll {
                    Some((lon, lat)) => task = self.go_to(lon, lat),
                    None => self.panel_note(false, crate::tr!("geo-panel", "bad-utm")),
                }
            }
            GeoPanelMsg::PickPoint => {
                // Picking happens on the drawing: the panel steps aside.
                self.geo.panel = None;
                self.active_modal = None;
                self.start_geo_info(i);
                return self.focus_cmd_input();
            }
        }
        self.refresh_geo_panel();
        task
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::window::geo_panel::State;

    fn fresh() -> OpenCADStudio {
        let mut app = OpenCADStudio::new_for_test();
        app.automation_op(r#"{"op":"new"}"#);
        app
    }

    fn panel(app: &OpenCADStudio) -> &State {
        app.geo.panel.as_ref().expect("panel open")
    }

    fn import_sample(app: &mut OpenCADStudio) {
        let dir = std::env::temp_dir().join(format!("ocs_panel_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("obra.geojson");
        std::fs::write(
            &path,
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[-96.14,19.13]},"properties":{"n":1}},{"type":"Feature","geometry":{"type":"Point","coordinates":[-96.141,19.131]},"properties":{"n":2}}]}"#,
        )
        .unwrap();
        let _ = app.dispatch_command(&format!("GEOIMPORT \"{}\"", path.display()));
    }

    #[test]
    fn crs_dialog_transforms_the_drawing_or_says_why_not() {
        use crate::ui::window::geo_crs::GeoCrsMsg;
        let mut app = fresh();
        let i = app.active_tab;
        app.tabs[i].scene.add_entity(EntityType::Line(document::entities::Line::from_points(
            document::types::Vector3::new(800_000.0, 2_117_000.0, 0.0),
            document::types::Vector3::new(800_400.0, 2_117_300.0, 0.0),
        )));
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOCRS");
        let _ = app.update(Message::GeoCrs(GeoCrsMsg::Select("EPSG:32615".into())));
        let _ = app.update(Message::GeoCrs(GeoCrsMsg::TransformDrawing));
        assert_eq!(app.drawing_crs(i).0.map(|d| d.id).as_deref(), Some("EPSG:32615"));
        let note = app.geo.dialog.as_ref().unwrap().transform_note.clone().unwrap();
        assert!(note.ok, "{note:?}");
    }

    #[test]
    fn every_geospatial_ribbon_button_runs_a_known_command() {
        let cmds = crate::modules::geospatial::commands();
        let mut seen = std::collections::HashSet::new();
        for c in &cmds {
            assert!(seen.insert(*c), "duplicate ribbon id {c}");
            let mut app = fresh();
            let _ = app.dispatch_command("GEOCRS 32614");
            app.command_line.last_error = None;
            let _ = app.dispatch_command(c);
            let err = app.command_line.last_error.clone().unwrap_or_default();
            assert!(!err.contains("Unknown command"), "{c}: {err}");
        }
        assert!(cmds.len() >= 20, "{}", cmds.len());
    }

    #[test]
    fn the_tab_is_registered_after_view() {
        let ids: Vec<_> = crate::modules::registry::all_modules().iter().map(|m| m.id()).collect();
        let v = ids.iter().position(|i| *i == "view").expect("view tab");
        assert_eq!(ids.get(v + 1), Some(&"geospatial"), "{ids:?}");
    }

    #[test]
    fn zones_parse() {
        assert_eq!(parse_zone("14N").map(|z| z.epsg), Some(32614));
        assert_eq!(parse_zone(" 19 s").map(|z| z.epsg), Some(32719));
        assert_eq!(parse_zone("30").map(|z| z.epsg), Some(32630));
        assert!(parse_zone("61N").is_none() && parse_zone("x").is_none() && parse_zone("14Q").is_none());
    }

    #[test]
    fn commands_open_the_panel_on_their_tab() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOLAYERS");
        assert_eq!(app.active_modal, Some(ModalKind::GeoPanel));
        assert_eq!(panel(&app).tab, Tab::Layers);
        let _ = app.update(Message::CloseModal);
        assert!(app.geo.panel.is_none());
        let _ = app.dispatch_command("GEOCACHE");
        assert_eq!(panel(&app).tab, Tab::Cache);
        let _ = app.update(Message::CloseModal);
        let _ = app.dispatch_command("GEOLOCATE");
        assert_eq!(panel(&app).tab, Tab::Locate);
        assert!(panel(&app).crs.is_empty(), "no CRS yet");
    }

    #[test]
    fn layers_tab_lists_map_and_gis_layers_and_toggles_them() {
        let mut app = fresh();
        let i = app.active_tab;
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOMAP AERIAL");
        import_sample(&mut app);
        let _ = app.dispatch_command("GEOLAYERS");
        let s = panel(&app);
        assert!(s.has_map && s.map.visible && s.map.opacity == 100.0, "{:?}", s.map);
        assert_eq!(s.layers.len(), 1);
        assert_eq!((s.layers[0].name.as_str(), s.layers[0].objects), ("GIS-obra", 2));

        // Map opacity: the slider applies on release, through GEOMAP OPACITY.
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::MapOpacity(40.0)));
        assert_eq!(app.geo_project(i).map_opacity, 1.0, "not while dragging");
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::MapOpacityDone));
        assert!((app.geo_project(i).map_opacity - 0.4).abs() < 1e-9);
        assert_eq!(panel(&app).map.opacity, 40.0);

        // Map off from the panel.
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::MapVisible(false)));
        assert!(!app.map_setting(i).1);

        // GIS layer off and 50 % transparent, each undoable.
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::LayerVisible("GIS-obra".into(), false)));
        assert!(app.tabs[i].scene.session.document.layers.get("GIS-obra").unwrap().flags.off);
        assert!(!panel(&app).layers[0].visible);
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::LayerTransparency("GIS-obra".into(), 50.0)));
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::LayerTransparencyDone("GIS-obra".into())));
        let t = app.tabs[i].scene.session.document.layers.get("GIS-obra").unwrap().transparency.as_percent();
        assert!((t - 0.5).abs() < 0.01, "{t}");
    }

    #[test]
    fn raster_rows_fade_hide_and_reorder() {
        let dir = std::env::temp_dir().join(format!("ocs_panel_raster_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("orto.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255])).save(&png).unwrap();
        std::fs::write(dir.join("orto.pgw"), "0.5\n0\n0\n-0.5\n800000.25\n2117999.75\n").unwrap();
        let mut app = fresh();
        let i = app.active_tab;
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command(&format!("GEOIMAGE \"{}\"", png.display()));
        let _ = app.dispatch_command("GEOLAYERS");
        let r = panel(&app).rasters.first().cloned().expect("raster listed");
        assert_eq!((r.name.as_str(), r.visible, r.fade), ("orto.png", true, 0.0));
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::RasterFade(r.handle, 30.0)));
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::RasterFadeDone(r.handle)));
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::RasterVisible(r.handle, false)));
        match app.tabs[i].scene.session.document.get_entity(document::Handle::new(r.handle)) {
            Some(EntityType::RasterImage(img)) => assert!(img.fade == 30 && img.common.invisible),
            e => panic!("{e:?}"),
        }
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::RasterBack(r.handle)));
        assert!(app.tabs[i].scene.selected_entities().is_empty(), "nothing left selected");
        // Hidden image back with one undo.
        let _ = app.update(Message::CloseModal);
        let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
        let _ = app.update(Message::History(crate::ui::messages::HistoryMsg::Undo));
        match app.tabs[i].scene.session.document.get_entity(document::Handle::new(r.handle)) {
            Some(EntityType::RasterImage(img)) => assert!(!img.common.invisible),
            e => panic!("{e:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cache_tab_drives_geocache() {
        let mut app = fresh();
        let _ = app.dispatch_command("GEOCACHE");
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::Offline(true)));
        assert!(app.geo.map.engine.settings.offline && panel(&app).offline);
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::Limit("128".into())));
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::ApplyLimit));
        assert_eq!(app.geo.map.engine.settings.max_bytes, 128 * 1024 * 1024);
        assert_eq!(panel(&app).cache.limit, "128.0 MB");
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::Offline(false)));
    }

    #[test]
    fn geolocation_by_lonlat_and_utm_centres_the_view() {
        let mut app = fresh();
        let i = app.active_tab;
        let _ = app.dispatch_command("GEOCRS 32614");
        let _ = app.dispatch_command("GEOLOCATE");
        for m in [GeoPanelMsg::Lon("-96.14".into()), GeoPanelMsg::Lat("19,13".into()), GeoPanelMsg::GoLonLat] {
            let _ = app.update(Message::GeoPanel(m));
        }
        let t = app.tabs[i].scene.view_state.camera.borrow().target;
        assert!((t.x - 800_878.94).abs() < 1.0 && (t.y - 2_117_674.13).abs() < 1.0, "{t:?}");
        assert!(panel(&app).centre.contains("-96.14") && panel(&app).centre.contains("14N"), "{}", panel(&app).centre);

        // The same place typed as UTM in another zone (15N).
        let to15 = Transformer::from_ids(&app.geo.catalog, "EPSG:32614", "EPSG:32615").unwrap();
        let (e, n) = to15.transform(801_000.0, 2_118_000.0).unwrap();
        for m in [GeoPanelMsg::East(format!("{e}")), GeoPanelMsg::North(format!("{n}")), GeoPanelMsg::Zone("15N".into()), GeoPanelMsg::GoUtm] {
            let _ = app.update(Message::GeoPanel(m));
        }
        let t = app.tabs[i].scene.view_state.camera.borrow().target;
        assert!((t.x - 801_000.0).abs() < 1.0 && (t.y - 2_118_000.0).abs() < 1.0, "{t:?}");

        let _ = app.update(Message::GeoPanel(GeoPanelMsg::Zone("99Q".into())));
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::GoUtm));
        assert!(matches!(panel(&app).note, Some((false, _))));

        // Pick point: the panel closes and GEOINFO waits for a point.
        let _ = app.update(Message::GeoPanel(GeoPanelMsg::PickPoint));
        assert!(app.active_modal.is_none());
        assert_eq!(app.tabs[i].active_cmd.as_ref().map(|c| c.name()), Some("GEOINFO"));
    }
}
