//! Map Providers dialog (GEOMAP): the drawing's background map, the provider
//! list, each service's own description (grid, CRS, levels, attribution),
//! a test tile download with preview, and custom services.
//!
//! The view is a pure function of [`State`]; `app::geo_map` fills it.

use crate::ui::message::Message;
use crate::ui::style::form::{field_style, hdivider, section_label};
use iced::widget::{button, checkbox, column, container, image, row, scrollable, text, text_input, Space};
use iced::{Element, Fill, Length, Theme};
use ocs_geo::providers::ProviderKind;

#[derive(Debug, Clone)]
pub enum GeoMapMsg {
    Select(String),
    /// Background map of the drawing on/off.
    MapOn(bool),
    /// Use the selected provider for the drawing.
    UseSelected,
    Connect,
    /// A service description arrived: provider id, body or error.
    Connected(String, Result<Vec<u8>, String>),
    Lon(String),
    Lat(String),
    Level(String),
    TestTile,
    /// A test tile arrived: provider id, tile label (`16/29218/15266`), body or error.
    TileLoaded(String, String, Result<Vec<u8>, String>),
    CustomName(String),
    CustomUrl(String),
    CustomKind(KindChoice),
    AddCustom,
    RemoveCustom,
}

/// The kinds a user can add (the supported ones).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindChoice(pub ProviderKind);

impl std::fmt::Display for KindChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.label())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub ok: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRow {
    pub id: String,
    pub name: String,
    /// Connection state shown after the name (●, …, ✕).
    pub status: String,
    /// The drawing's provider.
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct State {
    pub map_on: bool,
    /// `ESRI World Imagery` or "none".
    pub active_label: String,
    pub rows: Vec<ProviderRow>,
    pub selected: Option<String>,
    pub selected_builtin: bool,
    pub selected_connected: bool,
    pub connecting: bool,
    /// Label / value rows of the selected provider.
    pub details: Vec<(String, String)>,
    pub attribution: String,
    pub connect_note: Option<Note>,

    pub lon: String,
    pub lat: String,
    pub level: String,
    pub tile_loading: bool,
    pub tile_note: Option<Note>,
    pub tile_preview: Option<image::Handle>,

    pub custom_name: String,
    pub custom_url: String,
    pub custom_kind: Option<KindChoice>,
    pub custom_note: Option<Note>,
}

fn msg(m: GeoMapMsg) -> Message {
    Message::GeoMap(m)
}

fn list_item_style(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme: &Theme, status| {
        if selected {
            button::primary(theme, status)
        } else {
            button::subtle(theme, status)
        }
    }
}

fn note_view(note: &Option<Note>) -> Element<'_, Message> {
    match note {
        Some(n) => text(n.text.clone())
            .size(11)
            .style(if n.ok { text::success } else { text::danger })
            .into(),
        None => Space::new().height(0).into(),
    }
}

fn field<'a>(placeholder: &str, value: &'a str, on: fn(String) -> GeoMapMsg) -> iced::widget::TextInput<'a, Message> {
    text_input(placeholder, value)
        .on_input(move |s| msg(on(s)))
        .style(field_style)
        .size(12)
}

pub fn view(state: &State, sizing: crate::ui::modal::ModalSizing) -> Element<'_, Message> {
    let small = |s: String| text(s).size(12);

    // ── The drawing's background map ───────────────────────────────────
    let top = column![
        row![
            checkbox(state.map_on)
                .label(crate::tr!("geo-map", "map-on"))
                .text_size(12)
                .on_toggle(|on| msg(GeoMapMsg::MapOn(on))),
            Space::new().width(16),
            small(crate::tr!("geo-map", "active")),
            text(state.active_label.clone()).size(12),
        ]
        .spacing(8)
        .align_y(iced::Center),
        text(crate::tr!("geo-map", "viewport-pending")).size(11),
    ]
    .spacing(4);

    // ── Provider list ──────────────────────────────────────────────────
    let mut list = column![].spacing(2);
    for r in &state.rows {
        let selected = state.selected.as_deref() == Some(r.id.as_str());
        let name = if r.active { format!("★ {}", r.name) } else { r.name.clone() };
        list = list.push(
            button(row![text(name).size(12).width(Fill), text(r.status.clone()).size(11)].spacing(6))
                .on_press(msg(GeoMapMsg::Select(r.id.clone())))
                .style(list_item_style(selected))
                .padding([4, 8])
                .width(Fill),
        );
    }
    let providers = column![
        section_label(crate::tr!("geo-map", "providers").into()),
        container(scrollable(list).height(Fill))
            .style(container::bordered_box)
            .padding(2)
            .height(Fill),
    ]
    .spacing(6)
    .width(Length::FillPortion(2));

    // ── Selected provider ──────────────────────────────────────────────
    let mut details = column![].spacing(3);
    for (k, v) in &state.details {
        details = details.push(
            row![text(k.clone()).size(11).width(Length::Fixed(120.0)), text(v.clone()).size(11)].spacing(6),
        );
    }
    if !state.attribution.is_empty() {
        details = details.push(
            column![
                text(crate::tr!("geo-map", "attribution")).size(11),
                text(format!("© {}", state.attribution)).size(11),
            ]
            .spacing(2),
        );
    }
    let has_sel = state.selected.is_some();
    let actions = row![
        button(small(if state.connecting {
            crate::tr!("geo-map", "connecting")
        } else {
            crate::tr!("geo-map", "connect")
        }))
        .on_press_maybe((has_sel && !state.connecting).then_some(msg(GeoMapMsg::Connect))),
        button(small(crate::tr!("geo-map", "use-selected")))
            .on_press_maybe(has_sel.then_some(msg(GeoMapMsg::UseSelected)))
            .style(button::primary),
        Space::new().width(Fill),
        button(small(crate::tr!("geo-map", "remove-custom")))
            .on_press_maybe((has_sel && !state.selected_builtin).then_some(msg(GeoMapMsg::RemoveCustom))),
    ]
    .spacing(6);
    let info = column![
        section_label(crate::tr!("geo-map", "details").into()),
        container(scrollable(details).height(Fill))
            .style(container::bordered_box)
            .padding(6)
            .height(Fill)
            .width(Fill),
        note_view(&state.connect_note),
        actions,
    ]
    .spacing(6)
    .width(Length::FillPortion(3));

    let middle = row![providers, info].spacing(12).height(Fill);

    // ── Test tile ──────────────────────────────────────────────────────
    let preview: Element<'_, Message> = match &state.tile_preview {
        Some(handle) => image(handle.clone()).width(128).height(128).into(),
        None => container(Space::new().width(128).height(128))
            .style(container::bordered_box)
            .into(),
    };
    let test = row![
        column![
            section_label(crate::tr!("geo-map", "test-tile").into()),
            row![
                field(&crate::tr!("geo-map", "longitude"), &state.lon, GeoMapMsg::Lon),
                field(&crate::tr!("geo-map", "latitude"), &state.lat, GeoMapMsg::Lat),
                field(&crate::tr!("geo-map", "level"), &state.level, GeoMapMsg::Level).width(Length::Fixed(70.0)),
                button(small(if state.tile_loading {
                    crate::tr!("geo-map", "downloading")
                } else {
                    crate::tr!("geo-map", "download")
                }))
                .on_press_maybe(
                    (state.selected_connected && !state.tile_loading).then_some(msg(GeoMapMsg::TestTile))
                ),
            ]
            .spacing(6)
            .align_y(iced::Center),
            note_view(&state.tile_note),
        ]
        .spacing(4)
        .width(Fill),
        preview,
    ]
    .spacing(12);

    // ── Custom service ─────────────────────────────────────────────────
    let kinds: Vec<KindChoice> = ProviderKind::ALL
        .into_iter()
        .filter(|k| k.is_supported())
        .map(KindChoice)
        .collect();
    let custom = column![
        section_label(crate::tr!("geo-map", "custom").into()),
        row![
            field(&crate::tr!("geo-map", "custom-name"), &state.custom_name, GeoMapMsg::CustomName)
                .width(Length::Fixed(150.0)),
            crate::ui::dropdown_list::pick_list(state.custom_kind, kinds, |k| k.to_string())
                .on_select(|k| msg(GeoMapMsg::CustomKind(k)))
                .text_size(12)
                .padding([3, 6])
                .width(Length::Fixed(150.0)),
            field("https://…/MapServer  ·  https://…/{z}/{x}/{y}.png  ·  WMS / WMTS: https://…?LAYERS=…", &state.custom_url, GeoMapMsg::CustomUrl)
                .on_submit(msg(GeoMapMsg::AddCustom)),
            button(small(crate::tr!("geo-map", "add-custom"))).on_press(msg(GeoMapMsg::AddCustom)),
        ]
        .spacing(6)
        .align_y(iced::Center),
        note_view(&state.custom_note),
    ]
    .spacing(4);

    let buttons = row![
        Space::new().width(Fill),
        button(text(crate::t!("Close").into_owned()).size(12)).on_press(Message::CloseModal),
    ];

    container(
        column![top, hdivider(sizing.width), middle, test, custom, hdivider(sizing.width), buttons].spacing(10),
    )
    .padding(16)
    .width(sizing.width)
    .height(sizing.height)
    .into()
}
