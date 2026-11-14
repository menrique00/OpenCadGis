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

/// Colours of cut (red) and fill (blue): hatches and swatches.
pub(crate) const CUT_COLOR: (u8, u8, u8) = (205, 45, 45);
pub(crate) const FILL_COLOR: (u8, u8, u8) = (40, 100, 210);

/// What a volume compares its base with: a surface, or `None` = a level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareChoice(pub Option<String>);

impl std::fmt::Display for CompareChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(s) => write!(f, "{s}"),
            None => write!(f, "{}", tr("vol-level-choice")),
        }
    }
}

/// One volume surface of the drawing, with its last results.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VolumeRow {
    pub name: String,
    pub base: String,
    pub comparison: String,
    pub cut: f64,
    pub fill: f64,
    pub cut_area: f64,
    pub fill_area: f64,
    pub area: f64,
    pub min_dz: f64,
    pub max_dz: f64,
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
    // Volume surfaces (S5).
    NewVolume,
    VolName(String),
    VolBase(String),
    VolCompare(CompareChoice),
    VolLevel(String),
    VolInterval(String),
    VolShow(u8, bool),
    VolCreate,
    VolApply,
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
    /// The user changed `show` in the new-surface form (otherwise a large
    /// surface gets the large-surface default).
    pub show_touched: bool,
    pub analysis: AnalysisChoice,
    pub bands: String,
    pub slopes: String,
    // Volume surfaces (S5): list, new-volume form and selected volume's style.
    pub volumes: Vec<VolumeRow>,
    pub creating_volume: bool,
    pub vol_name: String,
    pub vol_base: Option<String>,
    pub vol_compare: Option<CompareChoice>,
    pub vol_level: String,
    pub vol_interval: String,
    pub vol_show: u8,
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
            show_touched: false,
            analysis: AnalysisChoice(0),
            bands: "6".into(),
            slopes: "0,2,5,10,15,25".into(),
            volumes: Vec::new(),
            creating_volume: false,
            vol_name: String::new(),
            vol_base: None,
            vol_compare: None,
            vol_level: "0".into(),
            vol_interval: "0".into(),
            vol_show: 7,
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

/// Colour swatch.
fn swatch(c: (u8, u8, u8)) -> Element<'static, Message> {
    container(Space::new().width(Length::Fixed(28.0)).height(Length::Fixed(12.0)))
        .style(move |_t: &Theme| container::Style {
            background: Some(Background::Color(iced::Color::from_rgb8(c.0, c.1, c.2))),
            ..container::Style::default()
        })
        .into()
}

/// Δz contour interval and drawn components of a volume.
fn volume_options(state: &State) -> Element<'_, Message> {
    let mut show = row![].spacing(12);
    for (bit, key) in [(1u8, "vol-show-cut"), (2, "vol-show-fill"), (4, "show-border"), (8, "vol-show-contours")] {
        show = show.push(
            checkbox(state.vol_show & bit != 0)
                .label(tr(key))
                .text_size(12)
                .on_toggle(move |v| msg(SurfaceMsg::VolShow(bit, v))),
        );
    }
    column![
        section_label(tr("style").into()),
        labelled(tr("vol-interval"), field(&state.vol_interval, SurfaceMsg::VolInterval).width(Length::Fixed(120.0))),
        labelled(tr("show"), show),
    ]
    .spacing(6)
    .into()
}

fn volume_form(state: &State) -> Element<'_, Message> {
    let surfaces: Vec<String> = state.rows.iter().map(|r| r.name.clone()).collect();
    let compare: Vec<CompareChoice> =
        surfaces.iter().cloned().map(|s| CompareChoice(Some(s))).chain(std::iter::once(CompareChoice(None))).collect();
    let level = state.vol_compare.as_ref().is_some_and(|c| c.0.is_none());
    column![
        section_label(tr("vol-new").into()),
        labelled(tr("name"), field(&state.vol_name, SurfaceMsg::VolName).width(Length::Fixed(240.0))),
        labelled(
            tr("vol-base"),
            crate::ui::dropdown_list::pick_list(state.vol_base.clone(), surfaces, |s| s.clone())
                .on_select(|s| msg(SurfaceMsg::VolBase(s)))
                .text_size(12)
                .padding([3, 6])
                .width(Length::Fixed(240.0)),
        ),
        labelled(
            tr("vol-compare"),
            crate::ui::dropdown_list::pick_list(state.vol_compare.clone(), compare, |c| c.to_string())
                .on_select(|c| msg(SurfaceMsg::VolCompare(c)))
                .text_size(12)
                .padding([3, 6])
                .width(Length::Fixed(240.0)),
        ),
        if level {
            labelled(tr("vol-level"), field(&state.vol_level, SurfaceMsg::VolLevel).width(Length::Fixed(120.0)))
        } else {
            Space::new().into()
        },
        text(tr("vol-note")).size(11),
        volume_options(state),
        row![Space::new().width(Fill), button(small(tr("vol-create"))).on_press(msg(SurfaceMsg::VolCreate)).padding([4, 16])],
    ]
    .spacing(6)
    .into()
}

fn volume_view<'a>(state: &'a State, v: &'a VolumeRow) -> Element<'a, Message> {
    let line = |c: (u8, u8, u8), label: String, vol: f64, area: f64| -> Element<'static, Message> {
        row![
            swatch(c),
            small(label).width(Length::Fixed(134.0)),
            small(format!("{vol:.2} m³")).width(Length::Fixed(130.0)),
            small(format!("{area:.1} m²")),
        ]
        .spacing(8)
        .align_y(iced::Center)
        .into()
    };
    column![
        section_label(format!("{} — {}", tr("vol-properties"), v.name).into()),
        stat(tr("vol-base"), v.base.clone()),
        stat(tr("vol-compare"), v.comparison.clone()),
        section_label(tr("vol-results").into()),
        line(CUT_COLOR, tr("vol-cut"), v.cut, v.cut_area),
        line(FILL_COLOR, tr("vol-fill"), v.fill, v.fill_area),
        stat(tr("vol-net"), format!("{:+.2} m³", v.fill - v.cut)),
        stat(tr("vol-area"), format!("{:.1} m²", v.area)),
        stat(tr("vol-dz"), format!("{:+.3} / {:+.3}", v.min_dz, v.max_dz)),
        text(tr("vol-note")).size(11),
        volume_options(state),
        row![
            button(small(tr("zoom"))).on_press(msg(SurfaceMsg::Zoom)).padding([4, 12]),
            button(small(tr("erase"))).on_press(msg(SurfaceMsg::Erase)).padding([4, 12]),
            Space::new().width(Fill),
            button(small(tr("vol-apply"))).on_press(msg(SurfaceMsg::VolApply)).padding([4, 16]),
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
    let selected = |name: &str| !state.creating && !state.creating_volume && state.selected.as_deref() == Some(name);
    for r in &state.rows {
        list = list.push(list_button(r.name.clone(), selected(&r.name), SurfaceMsg::Select(r.name.clone())));
    }
    list = list.push(Space::new().height(8)).push(list_button(format!("+ {}", tr("new")), state.creating, SurfaceMsg::New));
    list = list.push(Space::new().height(12)).push(section_label(tr("volumes").into()));
    for v in &state.volumes {
        list = list.push(list_button(v.name.clone(), selected(&v.name), SurfaceMsg::Select(v.name.clone())));
    }
    if state.rows.is_empty() {
        list = list.push(text(tr("vol-none")).size(11));
    } else {
        list = list.push(Space::new().height(8)).push(list_button(format!("+ {}", tr("vol-new")), state.creating_volume, SurfaceMsg::NewVolume));
    }

    let right: Element<'_, Message> = if state.creating_volume {
        volume_form(state)
    } else if let Some(r) = state.rows.iter().find(|r| selected(&r.name)) {
        surface_view(state, r)
    } else if let Some(v) = state.volumes.iter().find(|v| selected(&v.name)) {
        volume_view(state, v)
    } else {
        new_form(state)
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
    "analysis-none", "analysis-elevation", "analysis-slope", "bands", "slopes", "legend", "legend-area", "volumes", "vol-none",
    "vol-new", "vol-base", "vol-compare", "vol-level-choice", "vol-level", "vol-note", "vol-interval", "vol-show-cut",
    "vol-show-fill", "vol-show-contours", "vol-create", "vol-properties", "vol-results", "vol-cut", "vol-fill", "vol-net",
    "vol-area", "vol-dz", "vol-apply",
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
