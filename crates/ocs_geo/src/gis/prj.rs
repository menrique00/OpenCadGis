//! Coordinate systems written as WKT (ESRI `.prj`, OGC WKT 1, the common
//! parts of WKT 2) → [`SourceCrs`].
//!
//! Resolution order:
//! 1. an `AUTHORITY["EPSG", n]` / `ID["EPSG", n]` on the top node;
//! 2. a well-known name (`WGS_1984_UTM_Zone_14N`, `ETRS89 / UTM zone 30N`,
//!    `GCS_WGS_1984`, `WGS_1984_Web_Mercator_Auxiliary_Sphere` …), then any
//!    name of the full EPSG catalogue in EPSG or ESRI spelling
//!    (`NAD_1983_UTM_Zone_14N`, `MAGNA-SIRGAS / Colombia Bogota zone`);
//! 3. a PROJ definition built from the projection, its parameters, the
//!    spheroid and the linear unit (Transverse Mercator, Lambert Conformal
//!    Conic 1SP/2SP, Mercator, geographic). Datum shifts are not modelled:
//!    the datum is taken as WGS 84-compatible (true to < 1 m for ETRS89,
//!    NAD83, ITRF / SIRGAS realisations).

use super::SourceCrs;

#[derive(Debug, Clone, PartialEq)]
enum Item {
    Node(Node),
    Text(String),
    Number(f64),
}

#[derive(Debug, Clone, PartialEq)]
struct Node {
    keyword: String,
    items: Vec<Item>,
}

impl Node {
    fn name(&self) -> Option<&str> {
        match self.items.first() {
            Some(Item::Text(t)) => Some(t),
            _ => None,
        }
    }
    fn children(&self, kw: &str) -> Vec<&Node> {
        self.items
            .iter()
            .filter_map(|i| match i {
                Item::Node(n) if n.keyword.eq_ignore_ascii_case(kw) => Some(n),
                _ => None,
            })
            .collect()
    }
    fn child(&self, kw: &str) -> Option<&Node> {
        self.children(kw).into_iter().next()
    }
    fn numbers(&self) -> Vec<f64> {
        self.items
            .iter()
            .filter_map(|i| match i {
                Item::Number(n) => Some(*n),
                Item::Text(t) => t.parse().ok(),
                _ => None,
            })
            .collect()
    }
    /// Depth-first search for a node.
    fn find(&self, kw: &str) -> Option<&Node> {
        self.child(kw).or_else(|| {
            self.items.iter().find_map(|i| match i {
                Item::Node(n) => n.find(kw),
                _ => None,
            })
        })
    }
}

fn parse(text: &str) -> Option<Node> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let node = parse_node(&chars, &mut at)?;
    Some(node)
}

fn skip_ws(c: &[char], at: &mut usize) {
    while *at < c.len() && (c[*at].is_whitespace() || c[*at] == ',') {
        *at += 1;
    }
}

fn parse_node(c: &[char], at: &mut usize) -> Option<Node> {
    skip_ws(c, at);
    let start = *at;
    while *at < c.len() && (c[*at].is_alphanumeric() || c[*at] == '_') {
        *at += 1;
    }
    let keyword: String = c[start..*at].iter().collect();
    if keyword.is_empty() {
        return None;
    }
    skip_ws(c, at);
    let close = match c.get(*at)? {
        '[' => ']',
        '(' => ')',
        _ => return None,
    };
    *at += 1;
    let mut items = Vec::new();
    loop {
        skip_ws(c, at);
        match c.get(*at)? {
            ch if *ch == close => {
                *at += 1;
                break;
            }
            '"' => {
                *at += 1;
                let mut s = String::new();
                while *at < c.len() {
                    if c[*at] == '"' {
                        if c.get(*at + 1) == Some(&'"') {
                            s.push('"');
                            *at += 2;
                            continue;
                        }
                        break;
                    }
                    s.push(c[*at]);
                    *at += 1;
                }
                *at += 1;
                items.push(Item::Text(s));
            }
            ch if ch.is_ascii_digit() || *ch == '-' || *ch == '+' || *ch == '.' => {
                let s = *at;
                while *at < c.len() && (c[*at].is_ascii_alphanumeric() || matches!(c[*at], '-' | '+' | '.')) {
                    *at += 1;
                }
                let t: String = c[s..*at].iter().collect();
                items.push(Item::Number(t.parse().ok()?));
            }
            _ => {
                // A bare enum word (WKT 2 `AXIS["x", east]`) or a nested node.
                let save = *at;
                match parse_node(c, at) {
                    Some(n) => items.push(Item::Node(n)),
                    None => {
                        *at = save;
                        let s = *at;
                        while *at < c.len() && c[*at].is_alphanumeric() {
                            *at += 1;
                        }
                        if *at == s {
                            return None;
                        }
                        items.push(Item::Text(c[s..*at].iter().collect()));
                    }
                }
            }
        }
    }
    Some(Node { keyword, items })
}

fn authority(n: &Node) -> Option<u32> {
    let a = n.child("AUTHORITY").or_else(|| n.child("ID"))?;
    match (a.items.first(), a.items.get(1)) {
        (Some(Item::Text(org)), Some(code)) if org.eq_ignore_ascii_case("EPSG") => match code {
            Item::Text(t) => t.parse().ok(),
            Item::Number(v) => Some(*v as u32),
            _ => None,
        },
        _ => None,
    }
}

/// `WGS_1984_UTM_Zone_14N`, `WGS 84 / UTM zone 14N`, `ETRS89 / UTM zone 30N`.
fn code_from_name(name: &str) -> Option<u32> {
    let n = name.to_ascii_lowercase().replace(['_', '/'], " ");
    let n = n.split_whitespace().collect::<Vec<_>>().join(" ");
    let geographic = [
        ("gcs wgs 1984", 4326),
        ("wgs 84", 4326),
        ("wgs84", 4326),
        ("gcs etrs 1989", 4258),
        ("etrs89", 4258),
    ];
    if let Some((_, c)) = geographic.iter().find(|(k, _)| n == *k) {
        return Some(*c);
    }
    if n.contains("web mercator") || n.contains("pseudo mercator") || n.contains("pseudo-mercator") {
        return Some(3857);
    }
    let zone_part = n.split("utm zone ").nth(1)?;
    let digits: String = zone_part.chars().take_while(|c| c.is_ascii_digit()).collect();
    let zone: u32 = digits.parse().ok()?;
    let hemi = zone_part[digits.len()..].chars().next()?;
    if !(1..=60).contains(&zone) {
        return None;
    }
    let datum = n.split(" utm").next().unwrap_or("").trim();
    match (datum, hemi) {
        ("wgs 1984" | "wgs 84" | "wgs84", 'n') => Some(32600 + zone),
        ("wgs 1984" | "wgs 84" | "wgs84", 's') => Some(32700 + zone),
        ("etrs 1989" | "etrs89", 'n') if (28..=38).contains(&zone) => Some(25800 + zone),
        _ => None,
    }
}

fn param(n: &Node, names: &[&str]) -> Option<f64> {
    n.children("PARAMETER").into_iter().find_map(|p| {
        let name = p.name()?.to_ascii_lowercase().replace(' ', "_");
        names.contains(&name.as_str()).then(|| p.numbers().first().copied()).flatten()
    })
}

fn ellipsoid(n: &Node) -> String {
    match n.find("SPHEROID").or_else(|| n.find("ELLIPSOID")).map(Node::numbers) {
        Some(v) if v.len() >= 2 && v[1] == 0.0 => format!("+a={} +b={}", v[0], v[0]),
        Some(v) if v.len() >= 2 => format!("+a={} +rf={}", v[0], v[1]),
        _ => "+ellps=WGS84".into(),
    }
}

fn proj_from(root: &Node) -> Option<String> {
    let ell = ellipsoid(root);
    if root.keyword.eq_ignore_ascii_case("GEOGCS") || root.keyword.eq_ignore_ascii_case("GEOGCRS") {
        return Some(format!("+proj=longlat {ell} +no_defs"));
    }
    let projection = root.child("PROJECTION")?.name()?.to_ascii_lowercase();
    let g = |names: &[&str]| param(root, names).unwrap_or(0.0);
    let x0 = g(&["false_easting"]);
    let y0 = g(&["false_northing"]);
    let lon0 = g(&["central_meridian", "longitude_of_center", "longitude_of_origin", "longitude_of_natural_origin"]);
    let lat0 = g(&["latitude_of_origin", "latitude_of_center", "latitude_of_natural_origin"]);
    let k = param(root, &["scale_factor", "scale_factor_at_natural_origin"]).unwrap_or(1.0);
    let head = if projection.contains("transverse_mercator") {
        format!("+proj=tmerc +lat_0={lat0} +lon_0={lon0} +k={k} +x_0={x0} +y_0={y0}")
    } else if projection.contains("lambert_conformal_conic") {
        let lat1 = param(root, &["standard_parallel_1"]).unwrap_or(lat0);
        let lat2 = param(root, &["standard_parallel_2"]).unwrap_or(lat1);
        if projection.contains("1sp") {
            format!("+proj=lcc +lat_1={lat0} +lat_0={lat0} +lon_0={lon0} +k_0={k} +x_0={x0} +y_0={y0}")
        } else {
            format!("+proj=lcc +lat_0={lat0} +lon_0={lon0} +lat_1={lat1} +lat_2={lat2} +x_0={x0} +y_0={y0}")
        }
    } else if projection.contains("mercator") {
        format!("+proj=merc +lon_0={lon0} +k={k} +x_0={x0} +y_0={y0}")
    } else {
        return None;
    };
    // Linear unit: UNIT["Meter", 1.0] / UNIT["Foot_US", 0.3048006096012192].
    let to_meter = root.child("UNIT").and_then(|u| u.numbers().first().copied()).unwrap_or(1.0);
    let units = if (to_meter - 1.0).abs() < 1e-12 {
        "+units=m".to_string()
    } else {
        format!("+to_meter={to_meter}")
    };
    Some(format!("{head} {ell} {units} +no_defs"))
}

/// Reads a WKT coordinate system. Unknown text gives an unknown CRS.
pub fn read(wkt: &str) -> SourceCrs {
    let Some(root) = parse(wkt.trim()) else {
        return SourceCrs::default();
    };
    let name = root.name().map(str::to_string);
    let epsg = authority(&root)
        .or_else(|| name.as_deref().and_then(code_from_name))
        // Any other name of the EPSG registry, in EPSG or ESRI spelling.
        .or_else(|| name.as_deref().and_then(crate::crs::regional::code_by_name));
    SourceCrs {
        epsg,
        proj: if epsg.is_some() { None } else { proj_from(&root) },
        name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crs::{CrsCatalog, Transformer};

    const ESRI_UTM14: &str = r#"PROJCS["WGS_1984_UTM_Zone_14N",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-99.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;

    #[test]
    fn names_and_authorities() {
        assert_eq!(read(ESRI_UTM14).epsg, Some(32614));
        assert_eq!(read(r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["Degree",0.017453292519943295]]"#).epsg, Some(4326));
        assert_eq!(read(r#"PROJCS["ETRS89 / UTM zone 30N",GEOGCS["ETRS89"],PROJECTION["Transverse_Mercator"]]"#).epsg, Some(25830));
        assert_eq!(read(r#"PROJCS["WGS_1984_UTM_Zone_19S",GEOGCS["x"]]"#).epsg, Some(32719));
        assert_eq!(read(r#"PROJCS["WGS_1984_Web_Mercator_Auxiliary_Sphere",GEOGCS["x"]]"#).epsg, Some(3857));
        assert_eq!(read(r#"PROJCS["Whatever",GEOGCS["x"],AUTHORITY["EPSG","6372"]]"#).epsg, Some(6372));
        // WKT 2 with ID and bare enum words.
        assert_eq!(read(r#"PROJCRS["Some name",BASEGEOGCRS["WGS 84"],CS[Cartesian,2],AXIS["(E)",east],ID["EPSG",32615]]"#).epsg, Some(32615));
        assert!(read("garbage").is_unknown());
        // Names of the full EPSG catalogue, ESRI spelling.
        assert_eq!(read(r#"PROJCS["NAD_1983_UTM_Zone_14N",GEOGCS["x"]]"#).epsg, Some(26914));
        assert_eq!(read(r#"PROJCS["ETRS_1989_UTM_Zone_31N",GEOGCS["x"]]"#).epsg, Some(25831));
    }

    #[test]
    fn parameters_build_an_equivalent_proj() {
        // The same UTM zone under an unknown name: built from parameters,
        // it must transform exactly like the catalogue entry.
        let wkt = ESRI_UTM14.replace("WGS_1984_UTM_Zone_14N", "Obra_TM");
        let crs = read(&wkt);
        assert_eq!(crs.epsg, None);
        let proj = crs.proj.clone().unwrap();
        assert!(proj.starts_with("+proj=tmerc"), "{proj}");
        let cat = CrsCatalog::builtin();
        let def = crs.resolve(&cat).unwrap();
        let wgs = cat.by_epsg(4326).unwrap();
        let a = Transformer::new(&wgs, &def).unwrap().transform(-96.14, 19.13).unwrap();
        let b = Transformer::from_ids(&cat, "EPSG:4326", "EPSG:32614").unwrap().transform(-96.14, 19.13).unwrap();
        assert!((a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3, "{a:?} vs {b:?}");

        // US survey feet.
        let ft = wkt.replace(r#"UNIT["Meter",1.0]"#, r#"UNIT["Foot_US",0.3048006096012192]"#);
        assert!(read(&ft).proj.unwrap().contains("+to_meter=0.3048006096012192"));

        let lcc = r#"PROJCS["Mexico_ITRF2008_LCC",GEOGCS["GCS",DATUM["D",SPHEROID["GRS_1980",6378137.0,298.257222101]]],PROJECTION["Lambert_Conformal_Conic"],PARAMETER["False_Easting",2500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-102.0],PARAMETER["Standard_Parallel_1",17.5],PARAMETER["Standard_Parallel_2",29.5],PARAMETER["Latitude_Of_Origin",12.0],UNIT["Meter",1.0]]"#;
        let def = read(lcc).resolve(&cat).unwrap();
        let a = Transformer::new(&wgs, &def).unwrap().transform(-96.14, 19.13).unwrap();
        let b = Transformer::from_ids(&cat, "EPSG:4326", "EPSG:6372").unwrap().transform(-96.14, 19.13).unwrap();
        assert!((a.0 - b.0).abs() < 1e-2 && (a.1 - b.1).abs() < 1e-2, "{a:?} vs {b:?}");
    }
}
