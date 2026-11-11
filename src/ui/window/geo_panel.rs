//! GEOSPATIAL panel (GEOLAYERS / GEOCACHE / GEOLOCATE): the drawing's
//! geospatial layers, the map tile cache and "go to a location", in one
//! dialog with three tabs. Map providers and coordinate systems keep their
//! own dialogs (GEOMAP, GEOCRS); this panel links to them.
//!
//! The view is a pure function of [`State`]; `app::geo_panel` rebuilds the
//! lists from the drawing after every message.

use crate::app::Message;
use crate::ui::style::form::{field_style, hdivider, section_label};
use iced::widget::{button, checkbox, column, container, row, scrollable, slider, text, text_input, Space};
use iced::{Background, Border, Element, Fill, Length, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Layers,
    Cache,
    Locate,
}

#[derive(Debug, Clone)]
pub enum GeoPanelMsg {
    Tab(Tab),
    // ── Layers ──
    MapVisible(bool),
    /// Live slider value (percent opacity); applied on release.
    MapOpacity(f32),
    MapOpacityDone,
    OpenProviders,
    RasterVisible(u64, bool),
    RasterFade(u64, f32),
    RasterFadeDone(u64),
    RasterFront(u64),
    RasterBack(u64),
    LayerVisible(String, bool),
    LayerTransparency(String, f32),
    LayerTransparencyDone(String),
    // ── Cache ──
    Offline(bool),
    Limit(String),
    ApplyLimit,
    Clear,
    Purge,
    // ── Geolocation ──
    Lon(String),
    Lat(String),
    East(String),
    North(String),
    Zone(String),
    Size(String),
    GoLonLat,
    GoUtm,
    PickPoint,
    OpenCrs,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MapRow {
    pub provider: String,
    pub visible: bool,
    /// 0–100 % opacity.
    pub opacity: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RasterRow {
    pub handle: u64,
    pub name: String,
    pub visible: bool,
    /// 0–100 % fade (transparency).
    pub fade: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LayerRow {
    pub name: String,
    pub objects: usize,
    pub visible: bool,
    /// 0–100 % layer transparency.
    pub transparency: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct CacheInfo {
    pub available: bool,
    pub tiles: String,
    pub size: String,
    pub expired: String,
    pub limit: String,
    pub providers: Vec<(String, String, String)>,
    pub path: String,
    pub session: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    pub tab: Tab,
    /// Drawing CRS label, or empty when the drawing has none.
    pub crs: String,
    // Layers
    pub map: MapRow,
    pub has_map: bool,
    pub rasters: Vec<RasterRow>,
    pub layers: Vec<LayerRow>,
    // Cache
    pub cache: CacheInfo,
    pub offline: bool,
    pub limit_input: String,
    // Geolocation
    pub lon: String,
    pub lat: String,
    pub east: String,
    pub north: String,
    pub zone: String,
    pub size: String,
    /// View centre: "lon, lat (UTM zone …)".
    pub centre: String,
    pub note: Option<(bool, String)>,
}

/// A label of the panel (Fluent group `geo-panel`); keys are checked by
/// the `every_panel_label_is_in_the_catalogue` test.
pub(crate) fn tr(key: &str) -> String {
    crate::i18n::format_attribute("geo-panel", key, &[]).unwrap_or_else(|| key.to_string())
}

fn msg(m: GeoPanelMsg) -> Message {
    Message::GeoPanel(m)
}

fn small(s: String) -> iced::widget::Text<'static> {
    text(s).size(12)
}

fn tab_button(label: String, this: Tab, active: Tab) -> Element<'static, Message> {
    let on = this == active;
    button(text(label).size(12))
        .padding([4, 14])
        .on_press(msg(GeoPanelMsg::Tab(this)))
        .style(move |theme: &Theme, status| {
            let p = theme.palette();
            let pair = match (on, status) {
                (true, _) => p.primary.strong,
                (false, button::Status::Hovered | button::Status::Pressed) => p.background.strong,
                _ => p.background.weak,
            };
            button::Style {
                background: Some(Background::Color(pair.color)),
                text_color: pair.text,
                border: Border {
                    color: p.background.neutral.color,
                    width: 1.0,
                    radius: 3.0.into(),
                },
                ..button::Style::default()
            }
        })
        .into()
}

fn percent_slider<'a>(value: f32, on_change: impl Fn(f32) -> GeoPanelMsg + 'a, on_release: GeoPanelMsg) -> Element<'a, Message> {
    row![
        slider(0.0..=100.0, value, move |v| msg(on_change(v)))
            .on_release(msg(on_release))
            .step(1.0)
            .width(Length::Fixed(150.0)),
        text(format!("{value:.0} %")).size(11).width(Length::Fixed(44.0)),
    ]
    .spacing(6)
    .align_y(iced::Center)
    .into()
}

fn field<'a>(placeholder: String, value: &'a str, on_input: fn(String) -> GeoPanelMsg) -> iced::widget::TextInput<'a, Message> {
    text_input(&placeholder, value)
        .on_input(move |s| msg(on_input(s)))
        .style(field_style)
        .size(12)
}

fn layers_tab(state: &State) -> Element<'_, Message> {
    let mut col = column![].spacing(8);

    // Background map.
    col = col.push(section_label(tr("map-layer").into()));
    if state.has_map {
        col = col.push(
            row![
                checkbox(state.map.visible)
                    .label(state.map.provider.clone())
                    .text_size(12)
                    .on_toggle(|v| msg(GeoPanelMsg::MapVisible(v)))
                    .width(Fill),
                small(tr("opacity")),
                percent_slider(state.map.opacity, GeoPanelMsg::MapOpacity, GeoPanelMsg::MapOpacityDone),
                button(small(tr("providers"))).on_press(msg(GeoPanelMsg::OpenProviders)).padding([2, 8]),
            ]
            .spacing(8)
            .align_y(iced::Center),
        );
    } else {
        col = col.push(
            row![
                text(tr("no-map")).size(11).width(Fill),
                button(small(tr("providers"))).on_press(msg(GeoPanelMsg::OpenProviders)).padding([2, 8]),
            ]
            .align_y(iced::Center),
        );
    }

    // Raster images.
    col = col.push(section_label(tr("raster-layers").into()));
    if state.rasters.is_empty() {
        col = col.push(text(tr("no-rasters")).size(11));
    }
    for r in &state.rasters {
        let h = r.handle;
        col = col.push(
            row![
                checkbox(r.visible)
                    .label(r.name.clone())
                    .text_size(12)
                    .on_toggle(move |v| msg(GeoPanelMsg::RasterVisible(h, v)))
                    .width(Fill),
                small(tr("transparency")),
                percent_slider(r.fade, move |v| GeoPanelMsg::RasterFade(h, v), GeoPanelMsg::RasterFadeDone(h)),
                button(small(tr("front"))).on_press(msg(GeoPanelMsg::RasterFront(h))).padding([2, 8]),
                button(small(tr("back"))).on_press(msg(GeoPanelMsg::RasterBack(h))).padding([2, 8]),
            ]
            .spacing(8)
            .align_y(iced::Center),
        );
    }

    // GIS layers.
    col = col.push(section_label(tr("gis-layers").into()));
    if state.layers.is_empty() {
        col = col.push(text(tr("no-gis")).size(11));
    }
    for l in &state.layers {
        let (n1, n2, n3) = (l.name.clone(), l.name.clone(), l.name.clone());
        col = col.push(
            row![
                checkbox(l.visible)
                    .label(format!("{}  ({})", l.name, l.objects))
                    .text_size(12)
                    .on_toggle(move |v| msg(GeoPanelMsg::LayerVisible(n1.clone(), v)))
                    .width(Fill),
                small(tr("transparency")),
                percent_slider(l.transparency, move |v| GeoPanelMsg::LayerTransparency(n2.clone(), v), GeoPanelMsg::LayerTransparencyDone(n3)),
            ]
            .spacing(8)
            .align_y(iced::Center),
        );
    }
    col = col.push(text(tr("order-note")).size(11));
    scrollable(col.padding([0, 8])).height(Fill).into()
}

fn cache_tab(state: &State) -> Element<'_, Message> {
    let c = &state.cache;
    let line = |k: &str, v: &str| -> Element<'static, Message> {
        row![small(tr(k)).width(Length::Fixed(190.0)), small(v.to_string())].spacing(8).into()
    };
    let mut col = column![section_label(tr("cache-usage").into())].spacing(6);
    if c.available {
        col = col
            .push(line("cache-size", &c.size))
            .push(line("cache-tiles", &c.tiles))
            .push(line("cache-expired", &c.expired))
            .push(line("cache-limit", &c.limit));
        for (p, t, s) in &c.providers {
            col = col.push(
                row![Space::new().width(Length::Fixed(16.0)), text(format!("{p}: {t} · {s}")).size(11)].spacing(8),
            );
        }
        col = col.push(line("cache-session", &c.session)).push(text(c.path.clone()).size(10));
    } else {
        col = col.push(text(tr("cache-unavailable")).size(11));
    }
    col = col
        .push(section_label(tr("cache-settings").into()))
        .push(
            checkbox(state.offline)
                .label(tr("offline"))
                .text_size(12)
                .on_toggle(|v| msg(GeoPanelMsg::Offline(v))),
        )
        .push(text(tr("offline-note")).size(11))
        .push(
            row![
                small(tr("limit-mb")).width(Length::Fixed(190.0)),
                field("512".into(), &state.limit_input, GeoPanelMsg::Limit)
                    .on_submit(msg(GeoPanelMsg::ApplyLimit))
                    .width(Length::Fixed(90.0)),
                button(small(tr("apply"))).on_press(msg(GeoPanelMsg::ApplyLimit)).padding([2, 8]),
            ]
            .spacing(8)
            .align_y(iced::Center),
        )
        .push(
            row![
                button(small(tr("purge"))).on_press(msg(GeoPanelMsg::Purge)),
                button(small(tr("clear"))).on_press(msg(GeoPanelMsg::Clear)).style(button::danger),
            ]
            .spacing(8),
        );
    scrollable(col.padding([0, 8])).height(Fill).into()
}

fn locate_tab(state: &State) -> Element<'_, Message> {
    let mut col = column![].spacing(8);
    if state.crs.is_empty() {
        col = col.push(
            row![
                text(tr("need-crs")).size(12).style(text::danger).width(Fill),
                button(small(tr("open-crs"))).on_press(msg(GeoPanelMsg::OpenCrs)).padding([2, 8]),
            ]
            .align_y(iced::Center),
        );
    } else {
        col = col.push(row![small(tr("drawing-crs")).width(Length::Fixed(150.0)), small(state.crs.clone())].spacing(8));
        col = col.push(row![small(tr("view-centre")).width(Length::Fixed(150.0)), small(state.centre.clone())].spacing(8));
    }
    col = col
        .push(section_label(tr("go-lonlat").into()))
        .push(
            row![
                field(tr("longitude"), &state.lon, GeoPanelMsg::Lon).width(Length::Fixed(150.0)),
                field(tr("latitude"), &state.lat, GeoPanelMsg::Lat)
                    .on_submit(msg(GeoPanelMsg::GoLonLat))
                    .width(Length::Fixed(150.0)),
                button(small(tr("centre"))).on_press(msg(GeoPanelMsg::GoLonLat)).style(button::primary),
            ]
            .spacing(8)
            .align_y(iced::Center),
        )
        .push(section_label(tr("go-utm").into()))
        .push(
            row![
                field(tr("easting"), &state.east, GeoPanelMsg::East).width(Length::Fixed(150.0)),
                field(tr("northing"), &state.north, GeoPanelMsg::North).width(Length::Fixed(150.0)),
                field(tr("zone"), &state.zone, GeoPanelMsg::Zone)
                    .on_submit(msg(GeoPanelMsg::GoUtm))
                    .width(Length::Fixed(70.0)),
                button(small(tr("centre"))).on_press(msg(GeoPanelMsg::GoUtm)).style(button::primary),
            ]
            .spacing(8)
            .align_y(iced::Center),
        )
        .push(
            row![
                small(tr("view-size")).width(Length::Fixed(150.0)),
                field("600".into(), &state.size, GeoPanelMsg::Size).width(Length::Fixed(90.0)),
            ]
            .spacing(8)
            .align_y(iced::Center),
        )
        .push(section_label(tr("query").into()))
        .push(
            row![
                text(tr("pick-note")).size(11).width(Fill),
                button(small(tr("pick"))).on_press(msg(GeoPanelMsg::PickPoint)),
            ]
            .spacing(8)
            .align_y(iced::Center),
        );
    if let Some((ok, note)) = &state.note {
        col = col.push(text(note.clone()).size(11).style(if *ok { text::success } else { text::danger }));
    }
    scrollable(col.padding([0, 8])).height(Fill).into()
}

pub(crate) fn view(state: &State, sizing: crate::ui::modal::ModalSizing) -> Element<'_, Message> {
    let tabs = row![
        tab_button(tr("tab-layers"), Tab::Layers, state.tab),
        tab_button(tr("tab-cache"), Tab::Cache, state.tab),
        tab_button(tr("tab-locate"), Tab::Locate, state.tab),
    ]
    .spacing(4);
    let body = match state.tab {
        Tab::Layers => layers_tab(state),
        Tab::Cache => cache_tab(state),
        Tab::Locate => locate_tab(state),
    };
    let buttons = row![
        Space::new().width(Fill),
        button(text(crate::t!("Close").into_owned()).size(12)).on_press(Message::CloseModal),
    ];
    container(column![tabs, hdivider(sizing.width), container(body).height(Fill), hdivider(sizing.width), buttons].spacing(10))
        .padding(16)
        .width(sizing.width)
        .height(sizing.height)
        .into()
}

/// Every label key the panel uses.
#[cfg(test)]
pub(crate) const KEYS: &[&str] = &["title", "cache-size", "cache-tiles", "cache-expired", "cache-limit", "cache-session", "apply", "back", "cache-settings", "cache-unavailable", "cache-usage", "centre", "clear", "drawing-crs", "easting", "front", "gis-layers", "go-lonlat", "go-utm", "latitude", "limit-mb", "longitude", "map-layer", "need-crs", "no-gis", "no-map", "no-rasters", "northing", "offline", "offline-note", "opacity", "open-crs", "order-note", "pick", "pick-note", "providers", "purge", "query", "raster-layers", "tab-cache", "tab-layers", "tab-locate", "transparency", "view-centre", "view-size", "zone"];

#[cfg(test)]
mod tests {
    #[test]
    fn every_panel_label_is_in_the_catalogue() {
        for k in super::KEYS {
            assert!(crate::i18n::format_attribute("geo-panel", k, &[]).is_some(), "geo-panel.{k} missing");
        }
    }
}
