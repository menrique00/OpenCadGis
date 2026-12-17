//! Shared rules of the OGC web services (WMS, WMTS): URLs with key-value
//! parameters, XML capabilities documents, CRS names and exception reports.

use super::ProviderError;
use crate::crs::CrsCatalog;
use roxmltree::{Document, Node, ParsingOptions};

/// Ground metres of one degree on the OGC reference sphere (WMTS 1.0.0,
/// §6.1: `2 π · 6378137 / 360`), to turn scale denominators of geographic
/// tile matrices into degrees per pixel.
pub(super) const METRES_PER_DEGREE: f64 = 111_319.490_793_273_57;

/// Size of one "standardized rendering pixel" (OGC): 0.28 mm.
pub(super) const PIXEL_SIZE_M: f64 = 0.000_28;

/// A service URL split into its address and its query parameters.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OwsUrl {
    /// Everything before `?`, without fragment.
    pub base: String,
    /// Query parameters in order, names as written.
    pub params: Vec<(String, String)>,
}

impl OwsUrl {
    pub fn parse(url: &str) -> Result<Self, ProviderError> {
        let url = url.trim();
        let url = url.split('#').next().unwrap_or(url);
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(ProviderError::InvalidUrl(
                "it must start with https:// or http://".into(),
            ));
        }
        let (base, query) = url.split_once('?').unwrap_or((url, ""));
        let params = query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (k.to_string(), decode(v))
            })
            .collect();
        Ok(Self {
            base: base.to_string(),
            params,
        })
    }

    /// The value of parameter `name` (case-insensitive), if set and not empty.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.trim().is_empty())
    }

    /// The parameters the user added for the server itself (a `map=` of
    /// MapServer, an access key…): every one except those this crate sets.
    pub fn extra(&self, ours: &[&str]) -> Vec<(String, String)> {
        self.params
            .iter()
            .filter(|(k, _)| !ours.iter().any(|o| k.eq_ignore_ascii_case(o)))
            .cloned()
            .collect()
    }
}

/// `base` with `params` added to whatever query it already has. A parameter
/// of `base` that `params` also sets is replaced, not repeated (names are
/// case-insensitive): some services state `…?SERVICE=WMS&` as their address.
pub(super) fn with_params(base: &str, params: &[(String, String)]) -> String {
    let base = base.trim();
    let mut url = match base.split_once('?') {
        Some((address, query)) => {
            let kept: Vec<&str> = query
                .split('&')
                .filter(|p| {
                    let name = p.split('=').next().unwrap_or(p);
                    !p.is_empty() && !params.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
                })
                .collect();
            format!("{address}?{}", kept.join("&"))
        }
        None => base.to_string(),
    };
    for (k, v) in params {
        if url.ends_with('?') || url.ends_with('&') {
        } else if url.contains('?') {
            url.push('&');
        } else {
            url.push('?');
        }
        url.push_str(k);
        url.push('=');
        url.push_str(&encode(v));
    }
    url
}

/// Percent-encodes a query value. `,` `:` and `/` are kept: servers expect
/// them literally in `BBOX`, `CRS` and `FORMAT`.
pub(super) fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~,:/".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// Decodes `%XX` and `+` in a query value.
fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 3;
                        continue;
                    }
                    _ => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses an XML document. DTDs are allowed (WMS 1.1.1 capabilities declare
/// one) but never fetched.
pub(super) fn parse_xml(body: &[u8]) -> Result<Document<'_>, ProviderError> {
    let text = std::str::from_utf8(body)
        .map_err(|_| ProviderError::InvalidMetadata("the document is not UTF-8 text".into()))?;
    let text = text.trim_start_matches('\u{feff}');
    let options = ParsingOptions {
        allow_dtd: true,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options)
        .map_err(|e| ProviderError::InvalidMetadata(format!("not an XML document: {e}")))
}

/// The child elements of `node` with local name `name`.
pub(super) fn children<'a, 'i>(
    node: Node<'a, 'i>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |n| n.is_element() && n.tag_name().name() == name)
}

/// The first child element of `node` with local name `name`.
pub(super) fn child<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> Option<Node<'a, 'i>> {
    children(node, name).next()
}

/// The trimmed text of the first child `name`, if not empty.
pub(super) fn child_text(node: Node, name: &'static str) -> Option<String> {
    let text = child(node, name)?.text()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// An attribute by local name, whatever its namespace (`xlink:href`).
pub(super) fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
}

/// Two numbers separated by spaces (`TopLeftCorner`, `LowerCorner`).
pub(super) fn pair(text: &str) -> Option<(f64, f64)> {
    let mut it = text.split_whitespace().map(str::parse::<f64>);
    match (it.next(), it.next()) {
        (Some(Ok(a)), Some(Ok(b))) if a.is_finite() && b.is_finite() => Some((a, b)),
        _ => None,
    }
}

/// A CRS named by an OGC service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OwsCrs {
    pub epsg: u32,
    /// Whether the CRS is geographic (degrees).
    pub geographic: bool,
    /// Whether coordinates in this CRS's own axis order come latitude
    /// first: EPSG geographic CRS do, `CRS:84` / `OGC:CRS84` does not.
    pub lat_first: bool,
}

/// Reads the CRS names OGC services use: `EPSG:3857`,
/// `urn:ogc:def:crs:EPSG::3857`, `urn:ogc:def:crs:EPSG:6.18:3:3857`,
/// `http://www.opengis.net/def/crs/EPSG/0/3857`, `CRS:84`,
/// `urn:ogc:def:crs:OGC:1.3:CRS84`. ESRI and legacy Web Mercator codes
/// (900913, 102100, 102113) are read as EPSG:3857.
pub(super) fn parse_crs(name: &str, catalog: &CrsCatalog) -> Option<OwsCrs> {
    let name = name.trim();
    let upper = name.to_ascii_uppercase();
    if upper == "CRS:84" || upper.ends_with(":CRS84") || upper.ends_with("/CRS84") {
        return Some(OwsCrs {
            epsg: 4326,
            geographic: true,
            lat_first: false,
        });
    }
    if !(upper.contains("EPSG") || upper.contains("ESRI") || upper.starts_with("OSGEO")) {
        return None;
    }
    let digits = upper.rsplit([':', '/']).next()?;
    let code: i64 = digits.parse().ok()?;
    let epsg = super::arcgis::esri_wkid_to_epsg(code)?;
    let geographic = catalog.by_epsg(epsg).is_some_and(|d| d.is_geographic());
    Some(OwsCrs {
        epsg,
        geographic,
        lat_first: geographic,
    })
}

/// Reads an OGC exception report (WMS `ServiceExceptionReport`, OWS
/// `ExceptionReport`), which services send instead of an image or a
/// capabilities document, often with HTTP 200.
pub(super) fn exception_in(bytes: &[u8]) -> Option<ProviderError> {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace())?;
    if bytes[start] != b'<' {
        return None;
    }
    let doc = parse_xml(bytes).ok()?;
    let root = doc.root_element();
    if !matches!(
        root.tag_name().name(),
        "ServiceExceptionReport" | "ExceptionReport"
    ) {
        return None;
    }
    let report = root.descendants().find(|n| {
        n.is_element() && matches!(n.tag_name().name(), "ServiceException" | "Exception")
    });
    let code = report.and_then(|n| attr(n, "code").or_else(|| attr(n, "exceptionCode")));
    let message = report
        .map(|n| {
            n.descendants()
                .filter(|t| t.is_text())
                .filter_map(|t| t.text())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|m| !m.is_empty())
        .or_else(|| code.map(str::to_string))
        .unwrap_or_else(|| "exception report".into());
    let message = match code {
        Some(c) if !message.contains(c) => format!("{c}: {message}"),
        _ => message,
    };
    Some(ProviderError::Service {
        code: None,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_keep_the_users_parameters() {
        let u = OwsUrl::parse(" https://h/wms?map=/srv/a.map&LAYERS=roads,rivers&service=WMS ")
            .unwrap();
        assert_eq!(u.base, "https://h/wms");
        assert_eq!(u.get("layers"), Some("roads,rivers"));
        assert_eq!(
            u.extra(&["SERVICE", "LAYERS"]),
            vec![("map".to_string(), "/srv/a.map".to_string())]
        );
        assert!(OwsUrl::parse("ftp://h/wms").is_err());
        assert_eq!(
            OwsUrl::parse("https://h/w?x=a%20b+c").unwrap().get("x"),
            Some("a b c")
        );
        assert_eq!(
            OwsUrl::parse("https://h/w?x=%2").unwrap().get("x"),
            Some("%2")
        );
    }

    #[test]
    fn parameters_are_appended_encoded() {
        let p = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(
            with_params("https://h/wms", &[p("A", "1"), p("B", "x y&z")]),
            "https://h/wms?A=1&B=x%20y%26z"
        );
        assert_eq!(
            with_params("https://h/wms?", &[p("A", "1")]),
            "https://h/wms?A=1"
        );
        assert_eq!(
            with_params("https://h/wms?map=m&", &[p("A", "1")]),
            "https://h/wms?map=m&A=1"
        );
        assert_eq!(
            with_params(
                "https://h/wms?map=m",
                &[p("BBOX", "1,2,3,4"), p("CRS", "EPSG:3857")]
            ),
            "https://h/wms?map=m&BBOX=1,2,3,4&CRS=EPSG:3857"
        );
    }

    #[test]
    fn parameters_of_the_service_address_are_not_repeated() {
        let p = |k: &str, v: &str| (k.to_string(), v.to_string());
        let ours = [p("SERVICE", "WMS"), p("REQUEST", "GetMap")];
        for base in [
            "https://h/wms?SERVICE=WMS&",
            "https://h/wms?service=WMS",
            "https://h/wms?request=GetCapabilities&service=wms",
        ] {
            assert_eq!(
                with_params(base, &ours),
                "https://h/wms?SERVICE=WMS&REQUEST=GetMap",
                "{base}"
            );
        }
        // Anything else in the address stays as the service wrote it.
        assert_eq!(
            with_params("https://h/wms?map=%2Fa.map&SERVICE=WMS&", &ours),
            "https://h/wms?map=%2Fa.map&SERVICE=WMS&REQUEST=GetMap"
        );
    }

    #[test]
    fn crs_names() {
        let c = CrsCatalog::builtin();
        for name in [
            "EPSG:3857",
            "urn:ogc:def:crs:EPSG::3857",
            "urn:ogc:def:crs:EPSG:6.18:3:3857",
            "http://www.opengis.net/def/crs/EPSG/0/3857",
            "EPSG:900913",
            "EPSG:102100",
        ] {
            assert_eq!(
                parse_crs(name, &c),
                Some(OwsCrs {
                    epsg: 3857,
                    geographic: false,
                    lat_first: false
                }),
                "{name}"
            );
        }
        assert_eq!(
            parse_crs("urn:ogc:def:crs:EPSG::4326", &c),
            Some(OwsCrs {
                epsg: 4326,
                geographic: true,
                lat_first: true
            })
        );
        assert_eq!(
            parse_crs("CRS:84", &c),
            Some(OwsCrs {
                epsg: 4326,
                geographic: true,
                lat_first: false
            })
        );
        assert_eq!(
            parse_crs("urn:ogc:def:crs:OGC:1.3:CRS84", &c).map(|x| x.lat_first),
            Some(false)
        );
        assert_eq!(
            parse_crs("EPSG:32614", &c).map(|x| x.geographic),
            Some(false)
        );
        assert_eq!(parse_crs("AUTO:42001", &c), None);
    }

    #[test]
    fn exception_reports() {
        let wms = br#"<?xml version="1.0"?>
<ServiceExceptionReport version="1.3.0" xmlns="http://www.opengis.net/ogc">
  <ServiceException code="LayerNotDefined">Layer 'x' not found</ServiceException>
</ServiceExceptionReport>"#;
        assert_eq!(
            exception_in(wms),
            Some(ProviderError::Service {
                code: None,
                message: "LayerNotDefined: Layer 'x' not found".into()
            })
        );
        let ows = br#"<ows:ExceptionReport xmlns:ows="http://www.opengis.net/ows/1.1" version="1.1.0">
  <ows:Exception exceptionCode="TileOutOfRange" locator="TILEROW"><ows:ExceptionText>row 9 is out of range</ows:ExceptionText></ows:Exception>
</ows:ExceptionReport>"#;
        assert!(
            matches!(exception_in(ows), Some(ProviderError::Service { message, .. }) if message == "TileOutOfRange: row 9 is out of range")
        );
        assert_eq!(exception_in(b"<html>login</html>"), None);
        assert_eq!(exception_in(b"\x89PNG"), None);
    }
}
