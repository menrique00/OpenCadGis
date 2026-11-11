//! Coordinate System Manager (GEOCRS): the drawing's and the display's
//! coordinate reference system, a searchable CRS catalogue, projection
//! parameters, custom PROJ definitions, UTM zone detection and a test
//! transformation.
//!
//! The view is a pure function of [`State`]; `app::geo_crs` fills the
//! derived fields (results, details, test result) after every message.

use crate::app::Message;
use crate::ui::style::form::{field_style, hdivider, section_label};
use iced::widget::{button, column, container, row, scrollable, text, text_input, Space};
use iced::{Element, Fill, Length, Theme};

#[derive(Debug, Clone)]
pub enum GeoCrsMsg {
    Query(String),
    Select(String),
    SetDrawing,
    ClearDrawing,
    SetDisplay,
    ClearDisplay,
    Lon(String),
    Lat(String),
    DetectUtm,
    CustomName(String),
    CustomProj(String),
    AddCustom,
    RemoveCustom,
    TestX(String),
    TestY(String),
    /// Move the drawing's entities into the selected CRS (GEOREF TRANSFORM).
    TransformDrawing,
}

/// One row of the search result list.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResultRow {
    pub id: String,
    pub name: String,
}

/// A short status line under a section: success or failure.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Note {
    pub ok: bool,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    // ── Current assignment (filled by the app) ──
    /// `EPSG:32614 — WGS 84 / UTM zone 14N`, or "not assigned".
    pub drawing_label: String,
    /// Where the drawing CRS comes from (GEODATA, this session…).
    pub drawing_source: String,
    pub drawing_assigned: bool,
    pub display_label: String,
    pub display_assigned: bool,

    // ── Catalogue ──
    pub query: String,
    pub results: Vec<ResultRow>,
    /// Matches not listed because of the list limit.
    pub hidden_results: usize,
    pub selected: Option<String>,
    pub selected_is_custom: bool,
    /// Label / value rows describing the selected CRS.
    pub details: Vec<(String, String)>,

    // ── UTM detection ──
    pub lon: String,
    pub lat: String,
    pub detect_note: Option<Note>,

    // ── Custom CRS ──
    pub custom_name: String,
    pub custom_proj: String,
    pub custom_note: Option<Note>,

    // ── Test transformation ──
    /// `EPSG:32614 → EPSG:4326`.
    pub test_label: String,
    pub test_x: String,
    pub test_y: String,
    pub test_result: Option<Note>,
    /// Outcome of the last "Transform drawing".
    pub transform_note: Option<Note>,
}

fn msg(m: GeoCrsMsg) -> Message {
    Message::GeoCrs(m)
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
        Some(note) => text(note.text.clone())
            .size(11)
            .style(if note.ok { text::success } else { text::danger })
            .into(),
        None => Space::new().height(0).into(),
    }
}

fn field<'a>(
    placeholder: &str,
    value: &'a str,
    on_input: fn(String) -> GeoCrsMsg,
) -> iced::widget::TextInput<'a, Message> {
    text_input(placeholder, value)
        .on_input(move |s| msg(on_input(s)))
        .style(field_style)
        .size(12)
}

pub(crate) fn view(state: &State, sizing: crate::ui::modal::ModalSizing) -> Element<'_, Message> {
    let tr = |key: &str| -> String { label(key) };
    let small = |s: String| text(s).size(12);

    // ── Current assignment ─────────────────────────────────────────────
    let current = column![
        row![
            small(tr("drawing-crs")).width(Length::Fixed(130.0)),
            text(state.drawing_label.clone()).size(12).width(Fill),
            button(small(tr("clear")))
                .on_press_maybe(state.drawing_assigned.then_some(msg(GeoCrsMsg::ClearDrawing)))
                .padding([2, 8]),
        ]
        .spacing(8)
        .align_y(iced::Center),
        row![
            Space::new().width(Length::Fixed(130.0)),
            text(state.drawing_source.clone()).size(11),
        ]
        .spacing(8),
        row![
            small(tr("display-crs")).width(Length::Fixed(130.0)),
            text(state.display_label.clone()).size(12).width(Fill),
            button(small(tr("clear")))
                .on_press_maybe(state.display_assigned.then_some(msg(GeoCrsMsg::ClearDisplay)))
                .padding([2, 8]),
        ]
        .spacing(8)
        .align_y(iced::Center),
    ]
    .spacing(4);

    // ── Search + results ───────────────────────────────────────────────
    let mut rows = column![].spacing(2);
    for r in &state.results {
        let selected = state.selected.as_deref() == Some(r.id.as_str());
        rows = rows.push(
            button(
                row![
                    text(r.id.clone()).size(11).width(Length::Fixed(110.0)),
                    text(r.name.clone()).size(11),
                ]
                .spacing(6),
            )
            .on_press(msg(GeoCrsMsg::Select(r.id.clone())))
            .style(list_item_style(selected))
            .padding([3, 6])
            .width(Fill),
        );
    }
    if state.results.is_empty() {
        rows = rows.push(text(tr("no-results")).size(11));
    }
    if state.hidden_results > 0 {
        rows = rows.push(
            text(crate::tr!("geo-crs", "more-results", count = state.hidden_results)).size(11),
        );
    }
    let search = column![
        field(&tr("search-placeholder"), &state.query, GeoCrsMsg::Query),
        container(scrollable(rows).height(Fill))
            .style(container::bordered_box)
            .padding(2)
            .height(Fill),
    ]
    .spacing(6)
    .width(Length::FillPortion(1));

    // ── Selected CRS details + assignment buttons ──────────────────────
    let mut details = column![].spacing(3);
    if state.selected.is_some() {
        for (k, v) in &state.details {
            details = details.push(
                row![
                    text(k.clone()).size(11).width(Length::Fixed(120.0)),
                    text(v.clone()).size(11),
                ]
                .spacing(6),
            );
        }
    } else {
        details = details.push(text(tr("select-hint")).size(11));
    }
    let has_sel = state.selected.is_some();
    let assign = row![
        button(small(tr("set-drawing")))
            .on_press_maybe(has_sel.then_some(msg(GeoCrsMsg::SetDrawing)))
            .style(button::primary),
        button(small(tr("set-display"))).on_press_maybe(has_sel.then_some(msg(GeoCrsMsg::SetDisplay))),
        button(small(crate::tr!("geo-crs", "transform-drawing")))
            .on_press_maybe((has_sel && state.drawing_assigned).then_some(msg(GeoCrsMsg::TransformDrawing))),
        Space::new().width(Fill),
        button(small(tr("remove-custom")))
            .on_press_maybe(state.selected_is_custom.then_some(msg(GeoCrsMsg::RemoveCustom))),
    ]
    .spacing(6);
    let info = column![
        section_label(tr("details").into()),
        container(scrollable(details).height(Fill))
            .style(container::bordered_box)
            .padding(6)
            .height(Fill)
            .width(Fill),
        assign,
        note_view(&state.transform_note),
    ]
    .spacing(6)
    .width(Length::FillPortion(1));

    let catalogue = row![search, info].spacing(12).height(Fill);

    // ── Tools: UTM detection, custom CRS, test transformation ──────────
    let utm = column![
        section_label(tr("detect-utm").into()),
        row![
            field(&tr("longitude"), &state.lon, GeoCrsMsg::Lon),
            field(&tr("latitude"), &state.lat, GeoCrsMsg::Lat)
                .on_submit(msg(GeoCrsMsg::DetectUtm)),
            button(small(tr("detect"))).on_press(msg(GeoCrsMsg::DetectUtm)),
        ]
        .spacing(6)
        .align_y(iced::Center),
        note_view(&state.detect_note),
    ]
    .spacing(4)
    .width(Length::FillPortion(1));

    let test = column![
        section_label(tr("test-transform").into()),
        text(state.test_label.clone()).size(11),
        row![
            field("X", &state.test_x, GeoCrsMsg::TestX),
            field("Y", &state.test_y, GeoCrsMsg::TestY),
        ]
        .spacing(6),
        note_view(&state.test_result),
    ]
    .spacing(4)
    .width(Length::FillPortion(1));

    let custom = column![
        section_label(tr("custom-crs").into()),
        row![
            field(&tr("custom-name"), &state.custom_name, GeoCrsMsg::CustomName)
                .width(Length::Fixed(160.0)),
            field("+proj=… +no_defs", &state.custom_proj, GeoCrsMsg::CustomProj)
                .on_submit(msg(GeoCrsMsg::AddCustom)),
            button(small(tr("add-custom"))).on_press(msg(GeoCrsMsg::AddCustom)),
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
        column![
            current,
            hdivider(sizing.width),
            catalogue,
            row![utm, test].spacing(12),
            custom,
            hdivider(sizing.width),
            buttons,
        ]
        .spacing(10),
    )
    .padding(16)
    .width(sizing.width)
    .height(sizing.height)
    .into()
}

/// The dialog's fixed labels (Fluent group `geo-crs`).
pub(crate) fn label(key: &str) -> String {
    match key {
        "drawing-crs" => crate::tr!("geo-crs", "drawing-crs"),
        "display-crs" => crate::tr!("geo-crs", "display-crs"),
        "clear" => crate::tr!("geo-crs", "clear"),
        "no-results" => crate::tr!("geo-crs", "no-results"),
        "search-placeholder" => crate::tr!("geo-crs", "search-placeholder"),
        "select-hint" => crate::tr!("geo-crs", "select-hint"),
        "set-drawing" => crate::tr!("geo-crs", "set-drawing"),
        "set-display" => crate::tr!("geo-crs", "set-display"),
        "remove-custom" => crate::tr!("geo-crs", "remove-custom"),
        "details" => crate::tr!("geo-crs", "details"),
        "detect-utm" => crate::tr!("geo-crs", "detect-utm"),
        "longitude" => crate::tr!("geo-crs", "longitude"),
        "latitude" => crate::tr!("geo-crs", "latitude"),
        "detect" => crate::tr!("geo-crs", "detect"),
        "test-transform" => crate::tr!("geo-crs", "test-transform"),
        "custom-crs" => crate::tr!("geo-crs", "custom-crs"),
        "custom-name" => crate::tr!("geo-crs", "custom-name"),
        "add-custom" => crate::tr!("geo-crs", "add-custom"),
        _ => key.to_string(),
    }
}
