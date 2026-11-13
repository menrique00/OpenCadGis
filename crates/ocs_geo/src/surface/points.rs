//! Survey point files (CSV / TXT) for surfaces, in the layouts Civil 3D
//! imports: `PNEZD`, `PENZD`, `PNEZ`, `PENZ`, `NEZ`, `ENZ`, `ENZD`, `NEZD`
//! (P = point number, N = northing, E = easting, Z = elevation,
//! D = description).
//!
//! * **With a header row**, columns are found by name (`x`/`este`/`easting`,
//!   `y`/`norte`/`northing`, `z`/`cota`/`elevation`, `p`/`punto`/`id`,
//!   `d`/`desc`/`codigo` …), in any order.
//! * **Without a header**, the layout is the one given, or detected from
//!   the number of columns: 3 → ENZ, 4 → PNEZ (or ENZD when the 4th column
//!   is text), 5 or more → PNEZD.
//! * Delimiter: comma, semicolon, tab, `|` or spaces, detected from the
//!   first line. With `;` or tab, a decimal comma is accepted.
//! * Lines starting with `#` are comments. Rows that cannot be read (missing
//!   or non-numeric coordinates) are skipped and reported with their line.
//!
//! Coordinates are returned as read (x = easting, y = northing, z =
//! elevation): the caller knows the CRS and reprojects if needed.

use crate::gis::csv::{number, split_line, X_NAMES, Y_NAMES, Z_NAMES};

const P_NAMES: &[&str] = &["p", "pt", "point", "punto", "id", "num", "number", "numero", "número", "no", "nombre", "name"];
const D_NAMES: &[&str] = &["d", "desc", "description", "descripcion", "descripción", "code", "codigo", "código", "raw description"];

/// Column layout of a file without header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointFormat {
    /// Header names, or the column count when there is no header.
    #[default]
    Auto,
    Pnezd,
    Penzd,
    Pnez,
    Penz,
    Nez,
    Enz,
    Nezd,
    Enzd,
}

impl PointFormat {
    pub const ALL: [PointFormat; 8] = [
        PointFormat::Pnezd,
        PointFormat::Penzd,
        PointFormat::Pnez,
        PointFormat::Penz,
        PointFormat::Nez,
        PointFormat::Enz,
        PointFormat::Nezd,
        PointFormat::Enzd,
    ];

    /// `PNEZD`, … (`AUTO` for [`PointFormat::Auto`]).
    pub fn code(self) -> &'static str {
        match self {
            PointFormat::Auto => "AUTO",
            PointFormat::Pnezd => "PNEZD",
            PointFormat::Penzd => "PENZD",
            PointFormat::Pnez => "PNEZ",
            PointFormat::Penz => "PENZ",
            PointFormat::Nez => "NEZ",
            PointFormat::Enz => "ENZ",
            PointFormat::Nezd => "NEZD",
            PointFormat::Enzd => "ENZD",
        }
    }

    /// Parses `PNEZD`, `xyz` (= ENZ), `auto` … (case-insensitive).
    pub fn parse(s: &str) -> Option<PointFormat> {
        let up = s.trim().to_ascii_uppercase();
        if up == "XYZ" {
            return Some(PointFormat::Enz);
        }
        if up == "AUTO" {
            return Some(PointFormat::Auto);
        }
        PointFormat::ALL.into_iter().find(|f| f.code() == up)
    }

    /// Column of P, N, E, Z, D (`None` when the layout has no such column).
    fn columns(self) -> [Option<usize>; 5] {
        let code = self.code();
        let at = |c: char| code.find(c);
        [at('P'), at('N'), at('E'), at('Z'), at('D')]
    }
}

/// How to read a point file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PointFileOptions {
    pub format: PointFormat,
    /// `None` = detect.
    pub delimiter: Option<char>,
}

/// One survey point.
#[derive(Debug, Clone, PartialEq)]
pub struct SurveyPoint {
    pub number: Option<String>,
    /// Easting.
    pub x: f64,
    /// Northing.
    pub y: f64,
    /// Elevation.
    pub z: f64,
    pub description: Option<String>,
}

/// What a point file held.
#[derive(Debug, Clone, PartialEq)]
pub struct PointFile {
    pub points: Vec<SurveyPoint>,
    /// The layout used: a code, or `None` when columns were found by header.
    pub format: Option<PointFormat>,
    pub header: bool,
    /// `' '` for whitespace-separated files.
    pub delimiter: char,
    /// Rows not read: (1-based line, reason).
    pub skipped: Vec<(usize, String)>,
    /// Every point is a plausible longitude / latitude (±180, ±90): the
    /// caller should treat the file as geographic.
    pub geographic: bool,
}

impl PointFile {
    pub fn xyz(&self) -> Vec<[f64; 3]> {
        self.points.iter().map(|p| [p.x, p.y, p.z]).collect()
    }
}

fn fields(line: &str, delim: char) -> Vec<String> {
    if delim == ' ' {
        line.split_whitespace().map(str::to_string).collect()
    } else {
        split_line(line, delim)
    }
}

const TAB: char = '\u{9}';

fn detect_delimiter(line: &str) -> char {
    // Tab, `;` and `|` first: with them a comma is a decimal separator.
    if let Some(d) = [TAB, ';', '|'].into_iter().find(|d| split_line(line, *d).len() >= 3) {
        return d;
    }
    if split_line(line, ',').len() > 1 {
        ','
    } else {
        ' '
    }
}

fn find(header: &[String], names: &[&str]) -> Option<usize> {
    let lower: Vec<String> = header.iter().map(|h| h.trim().to_lowercase()).collect();
    names.iter().find_map(|n| lower.iter().position(|h| h == n))
}

/// Reads a point file.
pub fn read_points(text: &str, opts: &PointFileOptions) -> Result<PointFile, String> {
    let text = text.trim_start_matches('\u{feff}');
    // Records with their 1-based first line (a quoted field may span lines).
    let mut recs: Vec<(usize, String)> = Vec::new();
    let (mut cur, mut start) = (String::new(), 0);
    for (i, line) in text.lines().enumerate() {
        if cur.is_empty() {
            start = i + 1;
        } else {
            cur.push('\n');
        }
        cur.push_str(line);
        if cur.matches('"').count().is_multiple_of(2) {
            let r = std::mem::take(&mut cur);
            if !r.trim().is_empty() && !r.trim_start().starts_with('#') {
                recs.push((start, r));
            }
        }
    }
    if !cur.trim().is_empty() {
        recs.push((start, cur));
    }
    let Some((_, first)) = recs.first() else {
        return Err("the file has no points".into());
    };
    let delim = opts.delimiter.unwrap_or_else(|| detect_delimiter(first));
    let decimal_comma = delim == ';' || delim == '\t';
    let head = fields(first, delim);

    // A header: a first row whose coordinate columns are not numbers.
    let numeric = |s: &String| number(s, decimal_comma).is_some();
    let header_cols = {
        let (x, y) = (find(&head, X_NAMES), find(&head, Y_NAMES));
        match (x, y) {
            (Some(x), Some(y)) if !numeric(&head[x]) && !numeric(&head[y]) => {
                Some((find(&head, P_NAMES), y, x, find(&head, Z_NAMES)))
            }
            _ => None,
        }
    };
    // Columns of P, N, E, Z, D; the layout (None = by header); the data rows.
    type Layout<'a> = ([Option<usize>; 5], Option<PointFormat>, &'a [(usize, String)]);
    let (cols, format, body): Layout = match header_cols {
        Some((p, y, x, z)) => {
            let d = find(&head, D_NAMES).filter(|d| Some(*d) != p);
            ([p, Some(y), Some(x), z, d], None, &recs[1..])
        }
        None => {
            let f = match opts.format {
                PointFormat::Auto => match head.len() {
                    0..=2 => return Err(format!("line {}: a point needs at least 3 columns", recs[0].0)),
                    3 => PointFormat::Enz,
                    4 if !numeric(&head[3]) => PointFormat::Enzd,
                    4 => PointFormat::Pnez,
                    _ => PointFormat::Pnezd,
                },
                f => f,
            };
            (f.columns(), Some(f), &recs[..])
        }
    };
    let [pc, nc, ec, zc, dc] = cols;
    let (nc, ec) = (nc.ok_or("no northing / Y column")?, ec.ok_or("no easting / X column")?);
    let mut points = Vec::new();
    let mut skipped = Vec::new();
    for (line, rec) in body {
        let f = fields(rec, delim);
        let num = |c: Option<usize>| c.and_then(|c| f.get(c)).and_then(|v| number(v, decimal_comma));
        let (Some(x), Some(y)) = (num(Some(ec)), num(Some(nc))) else {
            skipped.push((*line, "missing or non-numeric easting / northing".to_string()));
            continue;
        };
        let Some(z) = num(zc) else {
            skipped.push((*line, "missing or non-numeric elevation".to_string()));
            continue;
        };
        let text = |c: Option<usize>| c.and_then(|c| f.get(c)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        // Without header, a whitespace-separated description keeps its spaces.
        let description = match (dc, delim, format) {
            (Some(d), ' ', Some(_)) if f.len() > d => Some(f[d..].join(" ")),
            _ => text(dc),
        };
        points.push(SurveyPoint { number: text(pc), x, y, z, description });
    }
    if points.is_empty() {
        return Err(match skipped.first() {
            Some((line, why)) => format!("no point could be read (line {line}: {why})"),
            None => "the file has no points".into(),
        });
    }
    let geographic = points.iter().all(|p| p.x.abs() <= 180.0 && p.y.abs() <= 90.0);
    Ok(PointFile { points, format, header: format.is_none(), delimiter: delim, skipped, geographic })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> PointFile {
        read_points(text, &PointFileOptions::default()).unwrap()
    }

    #[test]
    fn civil3d_pnezd_comma() {
        let f = read("1,2117674.135,800878.943,12.5,TN\n2,2117680.0,800890.25,13.0,BORDE CALLE\n");
        assert_eq!(f.format, Some(PointFormat::Pnezd));
        assert!(!f.header && !f.geographic);
        assert_eq!(f.points.len(), 2);
        let p = &f.points[0];
        assert_eq!((p.x, p.y, p.z), (800878.943, 2117674.135, 12.5));
        assert_eq!((p.number.as_deref(), p.description.as_deref()), (Some("1"), Some("TN")));
        assert_eq!(f.points[1].description.as_deref(), Some("BORDE CALLE"));
    }

    #[test]
    fn space_delimited_layouts_and_descriptions_with_spaces() {
        let f = read("1 2117674.1 800878.9 12.5 BORDE DE CALLE\n2 2117680 800890 13\n");
        assert_eq!((f.delimiter, f.format), (' ', Some(PointFormat::Pnezd)));
        assert_eq!(f.points[0].description.as_deref(), Some("BORDE DE CALLE"));
        assert_eq!(f.points[1].description, None);
        // ENZ (= XYZ) with tabs and decimal commas.
        let f = read("800878,9\t2117674,1\t12,5\n800890\t2117680\t13\n");
        assert_eq!((f.delimiter, f.format), ('\t', Some(PointFormat::Enz)));
        assert_eq!((f.points[0].x, f.points[0].y, f.points[0].z), (800878.9, 2117674.1, 12.5));
    }

    #[test]
    fn explicit_formats_swap_northing_and_easting() {
        let text = "7,800878.9,2117674.1,12.5\n";
        let pnez = read_points(text, &PointFileOptions { format: PointFormat::Pnez, delimiter: None }).unwrap();
        let penz = read_points(text, &PointFileOptions { format: PointFormat::Penz, delimiter: None }).unwrap();
        assert_eq!((pnez.points[0].x, pnez.points[0].y), (2117674.1, 800878.9));
        assert_eq!((penz.points[0].x, penz.points[0].y), (800878.9, 2117674.1));
        assert_eq!(PointFormat::parse("xyz"), Some(PointFormat::Enz));
        assert_eq!(PointFormat::parse("penzd"), Some(PointFormat::Penzd));
        assert_eq!(PointFormat::parse("nope"), None);
        // Four columns ending in text: ENZD.
        assert_eq!(read("800878.9,2117674.1,12.5,TN\n").format, Some(PointFormat::Enzd));
    }

    #[test]
    fn header_columns_in_any_order() {
        let f = read("Punto;Cota;Norte;Este;Descripcion\nA1;12,5;2117674,1;800878,9;TN\nA2;13;2117680;800890;\n");
        assert!(f.header && f.format.is_none());
        let p = &f.points[0];
        assert_eq!((p.x, p.y, p.z), (800878.9, 2117674.1, 12.5));
        assert_eq!((p.number.as_deref(), p.description.as_deref()), (Some("A1"), Some("TN")));
        assert_eq!(f.points[1].description, None);
        let f = read("x,y,z\n-96.14,19.13,10\n-96.15,19.14,11\n");
        assert!(f.geographic, "lon/lat values");
    }

    #[test]
    fn bad_rows_are_skipped_with_their_line_and_comments_ignored() {
        let f = read("# survey 2026-11-12\n1,2117674,800878,12.5,TN\n\n2,2117680,,13,TN\n3,2117690,800900,,TN\n4,2117700,800910,14,TN\n");
        assert_eq!(f.points.len(), 2);
        assert_eq!(f.skipped.iter().map(|s| s.0).collect::<Vec<_>>(), vec![4, 5]);
        assert!(f.skipped[1].1.contains("elevation"));
        assert!(read_points("", &PointFileOptions::default()).is_err());
        assert!(read_points("1,2\n3,4\n", &PointFileOptions::default()).is_err());
        assert!(read_points("a,b,c\nd,e,f\n", &PointFileOptions::default()).is_err());
    }
}
