//! Surfaces dialog (GEOSURFACE): the drawing's TIN surfaces with their
//! statistics, definition and display style, and a form to create one from
//! a CSV point file, in the spirit of Civil 3D's Prospector.
//!
//! The view is a pure function of [`State`]. Every action runs a GEOSURFACE
//! command (`app::geo_surface`), so the command line, scripts and this
//! dialog share one implementation.

use crate::app::Message;
use crate::ui::style::form::{field_style, hdivider, section_label};
use iced::widget::{button, checkbox, column, container, row, scrollable, text, text_input, Space};
use iced::{Background, Border, Element, Fill, Length, Theme};
use ocs_geo::surface::{DuplicatePolicy, PointFormat};

/// Analysis choice: 0 none, 1 elevation, 2 slope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalysisChoice(pub u8);

impl AnalysisChoice {
    pub const ALL: [AnalysisChoice; 3] = [AnalysisChoice(0), AnalysisChoice(1), AnalysisChoice(2)];

    pub fn word(self) -> &'static str {
        match self.0 {
            1 => "ELEVATION",
            2 => "SLOPE",
            _ => "NONE",
        }
    }
}

impl std::fmt::Display for AnalysisChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = match self.0 {
            1 => "analysis-elevation",
            2 => "analysis-slope",
            _ => "analysis-none",
        };
        write!(f, "{}", tr(key))
    }
}

/// One legend line: colour, range, plan area, share of the surface.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LegendRow {
    pub color: (u8, u8, u8),
    pub range: String,
    pub area: f64,
    pub percent: f64,
}

/// Point-file layout choice (shown by its code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatChoice(pub PointFormat);

impl std::fmt::Display for FormatChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            PointFormat::Auto => write!(f, "{}", tr("format-auto")),
            p => write!(f, "{}", p.code()),
        }
    }
}

/// Duplicate-point policy choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DupChoice(pub DuplicatePolicy);

impl DupChoice {
    pub const ALL: [DupChoice; 3] = [DupChoice(DuplicatePolicy::Last), DupChoice(DuplicatePolicy::First), DupChoice(DuplicatePolicy::Average)];

    pub fn word(self) -> &'static str {
        match self.0 {
            DuplicatePolicy::First => "FIRST",
            DuplicatePolicy::Last => "LAST",
            DuplicatePolicy::Average => "AVERAGE",
        }
    }
}

impl std::fmt::Display for DupChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = match self.0 {
            DuplicatePolicy::First => "dup-first",
            DuplicatePolicy::Last => "dup-last",
            DuplicatePolicy::Average => "dup-average",
        };
        write!(f, "{}", tr(key))
    }
}

#[derive(Debug, Clone)]
pub enum SurfaceMsg {
    Select(String),
    New,
    Name(String),
    File(String),
    Browse,
    Picked(Option<std::path::PathBuf>),
    Format(FormatChoice),
    MaxEdge(String),
    Duplicates(DupChoice),
    Interval(String),
    Major(String),
    Base(String),
    Smooth(u8),
    Show(u8, bool),
    Analysis(AnalysisChoice),
    Bands(String),
    Slopes(String),
    Create,
    Apply,
    Erase,
    Zoom,
}

/// One surface of the drawing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub name: String,
    pub points: usize,
    pub triangles: usize,
    pub min_z: f64,
    pub max_z: f64,
    pub mean_z: f64,
    pub area_2d: f64,
    pub area_3d: f64,
    pub source: String,
    pub format: String,
    /// Analysis bands of the surface (empty without analysis).
    pub legend: Vec<LegendRow>,
}

#[derive(Debug, Clone)]
pub(crate) struct State {
    pub rows: Vec<Row>,
    /// Surface shown on the right; `None` with `creating` = the new form.
    pub selected: Option<String>,
    pub creating: bool,
    // Form (new surface, or the selected one's options).
    pub name: String,
    pub file: String,
    pub format: FormatChoice,
    pub max_edge: String,
    pub duplicates: DupChoice,
    pub interval: String,
    pub major: String,
    pub base: String,
    pub smooth: u8,
    pub show: u8,
    pub analysis: AnalysisChoice,
    pub bands: String,
    pub slopes: String,
    /// Outcome of the last action: (ok, text).
    pub note: Option<(bool, String)>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            selected: None,
            creating: false,
            name: String::new(),
            file: String::new(),
            format: FormatChoice(PointFormat::Auto),
            max_edge: String::new(),
            duplicates: DupChoice(DuplicatePolicy::Last),
            interval: "1".into(),
            major: "5".into(),
            base: "0".into(),
            smooth: 0,
            show: 15,
            analysis: AnalysisChoice(0),
            bands: "6".into(),
            slopes: "0,2,5,10,15,25".into(),
            note: None,
        }
    }
}

/// A label of the dialog (Fluent group `geo-surface-panel`).
pub(crate) fn tr(key: &str) -> String {
    crate::i18n::format_attribute("geo-surface-panel", key, &[]).unwrap_or_else(|| key.to_string())
}

fn msg(m: SurfaceMsg) -> Message {
    Message::GeoSurface(m)
}

fn small(s: String) -> iced::widget::Text<'static> {
    text(s).size(12)
}

fn field<'a>(value: &'a str, on_input: fn(String) -> SurfaceMsg) -> iced::widget::TextInput<'a, Message> {
    text_input("", value).on_input(move |s| msg(on_input(s))).style(field_style).size(12)
}

fn labelled<'a>(label: String, input: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    row![small(label).width(Length::Fixed(170.0)), input.into()].spacing(8).align_y(iced::Center).into()
}

fn list_button(label: String, on: bool, m: SurfaceMsg) -> Element<'static, Message> {
    button(text(label).size(12))
        .width(Fill)
        .padding([4, 8])
        .on_press(msg(m))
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
                border: Border { color: p.background.neutral.color, width: 1.0, radius: 3.0.into() },
                ..button::Style::default()
            }
        })
        .into()
}

fn stat(label: String, value: String) -> Element<'static, Message> {
    row![small(label).width(Length::Fixed(170.0)), small(value)].spacing(8).into()
}

/// Build and style options, shared by the new form and a selected surface.
fn options(state: &State) -> Element<'_, Message> {
    let mut show = row![].spacing(12);
    for (bit, key) in [(1u8, "show-tin"), (2, "show-border"), (4, "show-major"), (8, "show-minor"), (16, "show-edges")] {
        show = show.push(
            checkbox(state.show & bit != 0)
                .label(tr(key))
                .text_size(12)
                .on_toggle(move |v| msg(SurfaceMsg::Show(bit, v))),
        );
    }
    let mut smooth = row![].spacing(4);
    for n in 0..=3u8 {
        let label = if n == 0 { tr("smooth-none") } else { n.to_string() };
        smooth = smooth.push(list_button(label, state.smooth == n, SurfaceMsg::Smooth(n)));
    }
    column![
        section_label(tr("build").into()),
        labelled(tr("max-edge"), field(&state.max_edge, SurfaceMsg::MaxEdge).width(Length::Fixed(120.0))),
        labelled(
            tr("duplicates"),
            crate::ui::dropdown_list::pick_list(Some(state.duplicates), DupChoice::ALL.to_vec(), |d| d.to_string())
                .on_select(|d| msg(SurfaceMsg::Duplicates(d)))
                .text_size(12)
                .padding([3, 6])
                .width(Length::Fixed(200.0)),
        ),
        section_label(tr("style").into()),
        labelled(tr("interval"), field(&state.interval, SurfaceMsg::Interval).width(Length::Fixed(120.0))),
        labelled(tr("major"), field(&state.major, SurfaceMsg::Major).width(Length::Fixed(120.0))),
        labelled(tr("base"), field(&state.base, SurfaceMsg::Base).width(Length::Fixed(120.0))),
        labelled(tr("smooth"), container(smooth).width(Length::Fixed(240.0))),
        labelled(tr("show"), show),
        section_label(tr("analysis").into()),
        labelled(
            tr("analysis-kind"),
            crate::ui::dropdown_list::pick_list(Some(state.analysis), AnalysisChoice::ALL.to_vec(), |a| a.to_string())
                .on_select(|a| msg(SurfaceMsg::Analysis(a)))
                .text_size(12)
                .padding([3, 6])
                .width(Length::Fixed(200.0)),
        ),
        labelled(tr("bands"), field(&state.bands, SurfaceMsg::Bands).width(Length::Fixed(120.0))),
        labelled(tr("slopes"), field(&state.slopes, SurfaceMsg::Slopes).width(Length::Fixed(240.0))),
    ]
    .spacing(6)
    .into()
}

/// Colour swatch, range, area and share of every band.
fn legend(rows: &[LegendRow]) -> Element<'_, Message> {
    let mut col = column![section_label(tr("legend").into())].spacing(3);
    for r in rows {
        let (red, g, b) = r.color;
        col = col.push(
            row![
                container(Space::new().width(Length::Fixed(28.0)).height(Length::Fixed(12.0))).style(move |_t: &Theme| container::Style {
                    background: Some(Background::Color(iced::Color::from_rgb8(red, g, b))),
                    ..container::Style::default()
                }),
                small(r.range.clone()).width(Length::Fixed(150.0)),
                small(format!("{:.1}", r.area)).width(Length::Fixed(110.0)),
                small(format!("{:.1} %", r.percent)),
            ]
            .spacing(8)
            .align_y(iced::Center),
        );
    }
    col.push(text(tr("legend-area")).size(11)).into()
}

fn new_form(state: &State) -> Element<'_, Message> {
    let formats: Vec<FormatChoice> =
        std::iter::once(PointFormat::Auto).chain(PointFormat::ALL).map(FormatChoice).collect();
    column![
        section_label(tr("new").into()),
        labelled(tr("name"), field(&state.name, SurfaceMsg::Name).width(Length::Fixed(240.0))),
        labelled(
            tr("file"),
            row![
                field(&state.file, SurfaceMsg::File).width(Fill),
                button(small(tr("browse"))).on_press(msg(SurfaceMsg::Browse)).padding([3, 10]),
            ]
            .spacing(6)
            .align_y(iced::Center),
        ),
        labelled(
            tr("format"),
            crate::ui::dropdown_list::pick_list(Some(state.format), formats, |f| f.to_string())
                .on_select(|f| msg(SurfaceMsg::Format(f)))
                .text_size(12)
                .padding([3, 6])
                .width(Length::Fixed(200.0)),
        ),
        text(tr("format-note")).size(11),
        options(state),
        row![Space::new().width(Fill), button(small(tr("create"))).on_press(msg(SurfaceMsg::Create)).padding([4, 16])],
    ]
    .spacing(6)
    .into()
}

fn surface_view<'a>(state: &'a State, r: &'a Row) -> Element<'a, Message> {
    let f = |v: f64| format!("{v:.3}");
    column![
        section_label(format!("{} — {}", tr("properties"), r.name).into()),
        stat(tr("points"), r.points.to_string()),
        stat(tr("triangles"), r.triangles.to_string()),
        stat(tr("elevations"), format!("{} / {} / {}", f(r.min_z), f(r.mean_z), f(r.max_z))),
        stat(tr("area-2d"), format!("{:.2}", r.area_2d)),
        stat(tr("area-3d"), format!("{:.2}", r.area_3d)),
        stat(tr("source"), format!("{}  ({})", r.source, r.format)),
        if r.legend.is_empty() { Space::new().into() } else { legend(&r.legend) },
        options(state),
        row![
            button(small(tr("zoom"))).on_press(msg(SurfaceMsg::Zoom)).padding([4, 12]),
            button(small(tr("erase"))).on_press(msg(SurfaceMsg::Erase)).padding([4, 12]),
            Space::new().width(Fill),
            button(small(tr("apply"))).on_press(msg(SurfaceMsg::Apply)).padding([4, 16]),
        ]
        .spacing(8),
    ]
    .spacing(6)
    .into()
}

pub(crate) fn view(state: &State, sizing: crate::ui::modal::ModalSizing) -> Element<'_, Message> {
    let mut list = column![section_label(tr("surfaces").into())].spacing(4);
    if state.rows.is_empty() {
        list = list.push(text(tr("none")).size(11));
    }
    for r in &state.rows {
        list = list.push(list_button(r.name.clone(), !state.creating && state.selected.as_deref() == Some(r.name.as_str()), SurfaceMsg::Select(r.name.clone())));
    }
    list = list.push(Space::new().height(8)).push(list_button(format!("+ {}", tr("new")), state.creating, SurfaceMsg::New));

    let right: Element<'_, Message> = match state.rows.iter().find(|r| !state.creating && state.selected.as_deref() == Some(r.name.as_str())) {
        Some(r) => surface_view(state, r),
        None => new_form(state),
    };
    let note: Element<'_, Message> = match &state.note {
        Some((ok, t)) => text(t.clone()).size(11).style(if *ok { text::success } else { text::danger }).into(),
        None => Space::new().into(),
    };
    let body = row![
        scrollable(list.padding([0, 6])).width(Length::Fixed(190.0)).height(Fill),
        scrollable(container(right).padding([0, 10])).width(Fill).height(Fill),
    ]
    .spacing(10);
    let buttons = row![
        note,
        Space::new().width(Fill),
        button(text(crate::t!("Close").into_owned()).size(12)).on_press(Message::CloseModal),
    ]
    .align_y(iced::Center);
    container(column![container(body).height(Fill), hdivider(sizing.width), buttons].spacing(10))
        .padding(16)
        .width(sizing.width)
        .height(sizing.height)
        .into()
}

/// Every label key the dialog uses.
#[cfg(test)]
pub(crate) const KEYS: &[&str] = &[
    "title", "surfaces", "none", "new", "name", "file", "browse", "format", "format-auto", "format-note", "build", "max-edge",
    "duplicates", "dup-first", "dup-last", "dup-average", "style", "interval", "major", "base", "smooth", "smooth-none", "show",
    "show-tin", "show-border", "show-major", "show-minor", "create", "properties", "points", "triangles", "elevations", "area-2d",
    "area-3d", "source", "zoom", "erase", "apply", "pick-title", "filter-points", "show-edges", "analysis", "analysis-kind",
    "analysis-none", "analysis-elevation", "analysis-slope", "bands", "slopes", "legend", "legend-area",
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_dialog_label_is_in_the_catalogue() {
        for k in super::KEYS {
            assert!(crate::i18n::format_attribute("geo-surface-panel", k, &[]).is_some(), "geo-surface-panel.{k} missing");
        }
    }
}
