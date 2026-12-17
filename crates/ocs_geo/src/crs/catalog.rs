//! CRS catalogue: embedded EPSG definitions, generated WGS 84 UTM zones and
//! user-defined CRS.

use super::{normalize_id, parse_proj, utm, CrsDef, CrsKind, EPSG_PREFIX, USER_PREFIX};
use crate::GeoError;
use serde::{Deserialize, Serialize};

/// The built-in catalogue. Add a CRS by appending an entry here; the
/// `builtin_catalogue_definitions_all_parse` test checks every definition.
const BUILTIN_JSON: &str = include_str!("catalog.json");

#[derive(Serialize, Deserialize)]
struct CatalogFile {
    version: u32,
    crs: Vec<CrsDef>,
}

const CATALOG_VERSION: u32 = 1;

/// The set of CRS the application knows: built-in EPSG entries, every
/// WGS 84 UTM zone (EPSG:32601–32660 north, 32701–32760 south, generated on
/// demand) and the user's custom CRS.
#[derive(Debug, Clone)]
pub struct CrsCatalog {
    builtin: Vec<CrsDef>,
    custom: Vec<CrsDef>,
}

impl Default for CrsCatalog {
    fn default() -> Self {
        Self::builtin()
    }
}

impl CrsCatalog {
    /// The built-in catalogue, without custom CRS.
    pub fn builtin() -> Self {
        let file: CatalogFile =
            serde_json::from_str(BUILTIN_JSON).expect("embedded CRS catalogue is valid JSON");
        Self {
            builtin: file.crs,
            custom: Vec::new(),
        }
    }

    /// Looks a CRS up by identifier (`EPSG:32614`, `32614`, `USER:Site`) or,
    /// failing that, by an exact alias (`UTM84-14N`, case-insensitive).
    pub fn get(&self, id: &str) -> Option<CrsDef> {
        let id = normalize_id(id);
        if let Some(code) = id.strip_prefix(EPSG_PREFIX).and_then(|c| c.parse().ok()) {
            if let Some(def) = self.by_epsg(code) {
                return Some(def);
            }
        }
        self.listed()
            .find(|def| def.id.eq_ignore_ascii_case(&id))
            .or_else(|| {
                self.listed()
                    .find(|def| def.aliases.iter().any(|a| a.eq_ignore_ascii_case(&id)))
            })
            .cloned()
            .or_else(|| utm::def_from_autodesk_code(&id))
            .or_else(|| {
                super::regional::code_by_name(&id)
                    .and_then(|c| self.by_epsg(c))
            })
    }

    /// Looks a CRS up by EPSG code; WGS 84 UTM zones not listed in the JSON
    /// are generated, and any other code comes from the full regional EPSG
    /// catalogue ([`super::regional`]).
    pub fn by_epsg(&self, code: u32) -> Option<CrsDef> {
        let id = format!("{EPSG_PREFIX}{code}");
        self.builtin
            .iter()
            .find(|def| def.id == id)
            .cloned()
            .or_else(|| utm::UtmZone::from_epsg(code).map(|zone| zone.crs_def()))
            .or_else(|| super::regional::get(code).and_then(|e| e.to_def()))
    }

    /// Every CRS for a picker list: built-in, all 120 UTM zones (not
    /// duplicated with built-in entries), then custom.
    pub fn all(&self) -> Vec<CrsDef> {
        let mut out: Vec<CrsDef> = self.builtin.clone();
        for zone in utm::UtmZone::all() {
            if !out.iter().any(|d| d.epsg() == Some(zone.epsg)) {
                out.push(zone.crs_def());
            }
        }
        out.extend(self.custom.iter().cloned());
        out
    }

    /// Case-insensitive search over identifier, EPSG code, name and aliases.
    /// Every whitespace-separated word of `query` must match. Results keep
    /// catalogue order ([`Self::all`]).
    pub fn search(&self, query: &str) -> Vec<CrsDef> {
        let words: Vec<String> = query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        if words.is_empty() {
            return self.all();
        }
        self.all()
            .into_iter()
            .filter(|def| {
                let haystack = format!(
                    "{} {} {}",
                    def.id,
                    def.name,
                    def.aliases.join(" ")
                )
                .to_lowercase();
                words.iter().all(|w| haystack.contains(w.as_str()))
            })
            .collect()
    }

    /// Custom CRS defined by the user.
    pub fn custom(&self) -> &[CrsDef] {
        &self.custom
    }

    /// Defines (or redefines) a custom CRS from a PROJ string. The kind is
    /// taken from the definition itself. Returns the stored CRS, whose id is
    /// `USER:<name>`.
    pub fn register_custom(&mut self, name: &str, proj: &str) -> Result<CrsDef, GeoError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(GeoError::InvalidName("the name is empty".into()));
        }
        if self.builtin.iter().any(|d| d.name.eq_ignore_ascii_case(name)) {
            return Err(GeoError::InvalidName(format!(
                "'{name}' is the name of a built-in coordinate system"
            )));
        }
        let parsed = parse_proj(proj)?;
        let def = CrsDef {
            id: format!("{USER_PREFIX}{name}"),
            name: name.to_string(),
            kind: if parsed.is_latlong() {
                CrsKind::Geographic
            } else {
                CrsKind::Projected
            },
            proj: proj.trim().to_string(),
            aliases: Vec::new(),
            area: None,
        };
        match self.custom.iter_mut().find(|d| d.id.eq_ignore_ascii_case(&def.id)) {
            Some(existing) => *existing = def.clone(),
            None => self.custom.push(def.clone()),
        }
        Ok(def)
    }

    /// Removes a custom CRS; `false` when no custom CRS has this id.
    pub fn remove_custom(&mut self, id: &str) -> bool {
        let before = self.custom.len();
        self.custom.retain(|d| !d.id.eq_ignore_ascii_case(id.trim()));
        self.custom.len() != before
    }

    /// Serialises the custom CRS (for the user's settings file).
    pub fn custom_to_json(&self) -> Result<String, GeoError> {
        serde_json::to_string_pretty(&CatalogFile {
            version: CATALOG_VERSION,
            crs: self.custom.clone(),
        })
        .map_err(|e| GeoError::Serialization(e.to_string()))
    }

    /// Loads custom CRS saved by [`Self::custom_to_json`], replacing the
    /// current ones. Every definition is validated; on any error nothing
    /// changes. Returns how many were loaded.
    pub fn load_custom_json(&mut self, json: &str) -> Result<usize, GeoError> {
        let file: CatalogFile =
            serde_json::from_str(json).map_err(|e| GeoError::Serialization(e.to_string()))?;
        let mut staged = Self {
            builtin: self.builtin.clone(),
            custom: Vec::new(),
        };
        for def in &file.crs {
            let name = def.id.strip_prefix(USER_PREFIX).unwrap_or(&def.name);
            staged.register_custom(name, &def.proj)?;
        }
        self.custom = staged.custom;
        Ok(self.custom.len())
    }

    fn listed(&self) -> impl Iterator<Item = &CrsDef> {
        self.builtin.iter().chain(self.custom.iter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalogue_has_the_required_systems() {
        let cat = CrsCatalog::builtin();
        for code in [4326, 3857, 32614, 32615, 32616] {
            assert!(cat.by_epsg(code).is_some(), "EPSG:{code} missing");
        }
    }

    #[test]
    fn builtin_catalogue_definitions_all_parse_and_kinds_match() {
        let cat = CrsCatalog::builtin();
        for def in cat.all() {
            let proj = def
                .to_proj()
                .unwrap_or_else(|e| panic!("{}: {e}", def.id));
            assert_eq!(
                proj.is_latlong(),
                def.is_geographic(),
                "{} kind disagrees with its definition",
                def.id
            );
        }
    }

    #[test]
    fn builtin_ids_are_unique() {
        let all = CrsCatalog::builtin().all();
        let mut ids: Vec<&str> = all.iter().map(|d| d.id.as_str()).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(before, ids.len());
    }

    #[test]
    fn get_accepts_the_usual_spellings() {
        let cat = CrsCatalog::builtin();
        for id in ["EPSG:32614", "epsg:32614", "EPSG 32614", "32614", " 32614 ", "UTM84-14N", "utm84-14n"] {
            assert_eq!(cat.get(id).map(|d| d.id), Some("EPSG:32614".into()), "{id}");
        }
        assert_eq!(cat.get("WGS84").map(|d| d.id), Some("EPSG:4326".into()));
        assert_eq!(cat.get("Web Mercator").map(|d| d.id), Some("EPSG:3857".into()));
        assert!(cat.get("EPSG:99999").is_none());
        // Any EPSG code and name of the full catalogue.
        assert_eq!(cat.get("25830").map(|d| d.name), Some("ETRS89 / UTM zone 30N".into()));
        assert_eq!(cat.get("ETRS_1989_UTM_Zone_30N").map(|d| d.id), Some("EPSG:25830".into()));
        assert!(cat.get("nonsense").is_none());
    }

    #[test]
    fn utm_zones_outside_the_json_are_generated() {
        let cat = CrsCatalog::builtin();
        let def = cat.by_epsg(32633).expect("UTM 33N");
        assert_eq!(def.name, "WGS 84 / UTM zone 33N");
        assert!(def.proj.contains("+zone=33") && !def.proj.contains("+south"));
        let south = cat.by_epsg(32721).expect("UTM 21S");
        assert!(south.proj.contains("+zone=21") && south.proj.contains("+south"));
        let ups = cat.by_epsg(32661).expect("UPS North, from the regional catalogue");
        assert!(!ups.name.contains("UTM"), "32661 is UPS North, not UTM: {}", ups.name);
        assert!(cat.by_epsg(32600).is_none());
        assert_eq!(cat.get("UTM84-33S").map(|d| d.id), Some("EPSG:32733".into()));
    }

    #[test]
    fn all_lists_every_utm_zone_once() {
        let all = CrsCatalog::builtin().all();
        let utm = all
            .iter()
            .filter(|d| matches!(d.epsg(), Some(32601..=32660 | 32701..=32760)))
            .count();
        assert_eq!(utm, 120);
    }

    #[test]
    fn search_by_code_name_and_alias() {
        let cat = CrsCatalog::builtin();
        let ids = |q: &str| cat.search(q).into_iter().map(|d| d.id).collect::<Vec<_>>();
        assert_eq!(ids("32614"), vec!["EPSG:32614"]);
        assert_eq!(ids("utm zone 14n"), vec!["EPSG:32614"]);
        assert!(ids("pseudo-mercator").contains(&"EPSG:3857".to_string()));
        assert!(ids("mexico").contains(&"EPSG:6372".to_string()));
        assert_eq!(ids("utm 16n"), vec!["EPSG:32616"]);
        assert!(ids("no such system").is_empty());
        assert_eq!(cat.search("  ").len(), cat.all().len());
    }

    #[test]
    fn custom_crs_register_replace_remove() {
        let mut cat = CrsCatalog::builtin();
        let def = cat
            .register_custom("Obra local", "+proj=tmerc +lat_0=19 +lon_0=-96.1 +k=1 +x_0=1000 +y_0=1000 +ellps=WGS84 +units=m +no_defs")
            .unwrap();
        assert_eq!(def.id, "USER:Obra local");
        assert_eq!(def.kind, CrsKind::Projected);
        assert!(def.is_custom());
        assert_eq!(cat.get("USER:Obra local"), Some(def.clone()));
        assert_eq!(cat.search("obra").len(), 1);

        // Same name replaces, no duplicate.
        cat.register_custom("Obra local", "+proj=longlat +ellps=GRS80 +no_defs").unwrap();
        assert_eq!(cat.custom().len(), 1);
        assert_eq!(cat.custom()[0].kind, CrsKind::Geographic);

        assert!(cat.remove_custom("USER:Obra local"));
        assert!(!cat.remove_custom("USER:Obra local"));
        assert!(cat.custom().is_empty());
    }

    #[test]
    fn custom_crs_rejects_bad_input() {
        let mut cat = CrsCatalog::builtin();
        assert!(matches!(
            cat.register_custom("x", "+proj=doesnotexist"),
            Err(GeoError::InvalidDefinition { .. })
        ));
        assert!(matches!(cat.register_custom("  ", "+proj=longlat +ellps=WGS84"), Err(GeoError::InvalidName(_))));
        assert!(matches!(cat.register_custom("WGS 84", "+proj=longlat +ellps=WGS84"), Err(GeoError::InvalidName(_))));
        assert!(cat.custom().is_empty());
    }

    #[test]
    fn custom_crs_json_round_trip_and_atomic_load() {
        let mut cat = CrsCatalog::builtin();
        cat.register_custom("A", "+proj=utm +zone=14 +ellps=GRS80 +units=m +no_defs").unwrap();
        cat.register_custom("B", "+proj=longlat +ellps=WGS84 +no_defs").unwrap();
        let json = cat.custom_to_json().unwrap();

        let mut other = CrsCatalog::builtin();
        assert_eq!(other.load_custom_json(&json).unwrap(), 2);
        assert_eq!(other.custom(), cat.custom());

        // A file with one broken definition leaves the catalogue untouched.
        let broken = json.replace("+proj=longlat", "+proj=broken");
        assert!(other.load_custom_json(&broken).is_err());
        assert_eq!(other.custom(), cat.custom());
        assert!(other.load_custom_json("not json").is_err());
    }
}
