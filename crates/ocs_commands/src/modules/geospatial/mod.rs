// Geospatial module — the GEOSPATIAL ribbon tab (Phase 7 of the geospatial
// subsystem, docs/geospatial/user_guide.md). Every button runs an existing
// GEO* command, so the ribbon, the command line and automation share one
// implementation (src/app/geo_*.rs); this file only lays the tab out.

use crate::modules::{CadModule, IconKind, ModuleEvent, RibbonGroup, RibbonItem, ToolDef};

macro_rules! icon {
    ($name:literal) => {
        IconKind::Svg(include_bytes!(concat!("../../../../../assets/icons/geo/geo_", $name, ".svg")))
    };
}

fn tool(id: &'static str, label: &'static str, icon: IconKind) -> ToolDef {
    ToolDef {
        id,
        label,
        icon,
        event: ModuleEvent::Command(id.to_string()),
    }
}

/// Every command the tab can run (also checked by the tests).
pub fn commands() -> Vec<&'static str> {
    let mut out = Vec::new();
    for g in GeospatialModule.ribbon_groups() {
        for item in &g.tools {
            match item {
                RibbonItem::Tool(t) | RibbonItem::LabeledTool(t) | RibbonItem::LargeTool(t) => out.push(t.id),
                RibbonItem::LargeDropdown { items, .. } | RibbonItem::LabeledDropdown { items, .. } | RibbonItem::Dropdown { items, .. } => {
                    out.extend(items.iter().map(|i| i.0))
                }
                RibbonItem::ToolGrid { columns } => out.extend(columns.iter().flatten().map(|t| t.id)),
                _ => {}
            }
        }
    }
    out
}

pub struct GeospatialModule;

impl CadModule for GeospatialModule {
    fn id(&self) -> &'static str {
        "geospatial"
    }
    fn title(&self) -> &'static str {
        "Geospatial"
    }

    fn ribbon_groups(&self) -> &[RibbonGroup] {
        static GROUPS: std::sync::OnceLock<Vec<RibbonGroup>> = std::sync::OnceLock::new();
        GROUPS.get_or_init(|| {
            vec![
                RibbonGroup {
                    title: "Map",
                    tools: vec![
                        RibbonItem::LargeTool(tool("GEOMAP", "Map\nProviders", icon!("map"))),
                        RibbonItem::LargeDropdown {
                            id: "GEO_MAP_TYPE",
                            label: "Map\nType",
                            icon: icon!("aerial"),
                            items: vec![
                                ("GEOMAP carto.voyager", "Carto Voyager", icon!("map")),
                                ("GEOMAP AERIAL", "Aerial", icon!("aerial")),
                                ("GEOMAP ROAD", "Streets", icon!("map")),
                                ("GEOMAP esri.world_topo_map", "Esri Topo", icon!("utm")),
                                ("GEOMAP HILLSHADE", "Hillshade", icon!("opacity")),
                            ],
                            default: "GEOMAP carto.voyager",
                        },
                        RibbonItem::LabeledTool(tool("GEOMAP TOGGLE", "Map On/Off", icon!("map_toggle"))),
                        RibbonItem::LabeledTool(tool("GEOMAP REFRESH", "Refresh Map", icon!("refresh"))),
                        RibbonItem::LabeledTool(tool("GEOLAYERS MAP", "Transparency", icon!("opacity"))),
                    ],
                },
                RibbonGroup {
                    title: "Coordinate System",
                    tools: vec![
                        RibbonItem::LargeTool(tool("GEOCRS", "Coordinate\nSystem", icon!("crs"))),
                        RibbonItem::LabeledTool(tool("GEOCRS ?", "Current CRS", icon!("info"))),
                        RibbonItem::LabeledTool(tool("GEOINFO CENTER", "Detect UTM", icon!("utm"))),
                        RibbonItem::LabeledTool(tool("GEOREF", "Georeference", icon!("transform"))),
                    ],
                },
                RibbonGroup {
                    title: "Layers",
                    tools: vec![RibbonItem::LargeTool(tool("GEOLAYERS", "Geo\nLayers", icon!("layers")))],
                },
                RibbonGroup {
                    title: "Cache",
                    tools: vec![
                        RibbonItem::LargeTool(tool("GEOCACHE", "Tile\nCache", icon!("cache"))),
                        RibbonItem::LabeledTool(tool("GEOCACHE OFFLINE", "Offline Mode", icon!("offline"))),
                    ],
                },
                RibbonGroup {
                    title: "Geolocation",
                    tools: vec![
                        RibbonItem::LargeTool(tool("GEOLOCATE", "Go To\nLocation", icon!("locate"))),
                        RibbonItem::LabeledTool(tool("GEOINFO", "Point Coordinates", icon!("info"))),
                    ],
                },
                RibbonGroup {
                    title: "GIS",
                    tools: vec![
                        RibbonItem::LargeTool(tool("GEOIMPORT", "Import\nGIS Data", icon!("import"))),
                        RibbonItem::LabeledTool(tool("GEOIMAGE", "Georeferenced Image", icon!("image"))),
                        RibbonItem::LabeledTool(tool("GEOEXPORT", "Export GeoJSON", icon!("export"))),
                        RibbonItem::LabeledTool(tool("GEOATTR", "GIS Attributes", icon!("attributes"))),
                        RibbonItem::LabeledTool(tool("GEOGRID", "Coordinate Grid", icon!("grid"))),
                        RibbonItem::LabeledTool(tool("GEOGRID ERASE", "Remove Grid", icon!("grid"))),
                    ],
                },
                RibbonGroup {
                    title: "Surfaces",
                    tools: vec![
                        RibbonItem::LargeTool(tool("GEOSURFACE", "Surface\nManager", icon!("surface"))),
                        RibbonItem::LabeledTool(tool("GEOSURFACE NEW", "Surface from CSV", icon!("surface_new"))),
                        RibbonItem::LabeledTool(tool("GEOSURFACE VOLUME", "Cut/Fill Volume", icon!("surface_volume"))),
                        RibbonItem::LabeledTool(tool("GEOSURFACE ?", "Surface Report", icon!("info"))),
                    ],
                },
                RibbonGroup {
                    title: "Measure",
                    tools: vec![
                        RibbonItem::LargeTool(tool("GEODIST", "Geodetic\nDistance", icon!("dist"))),
                        RibbonItem::LargeTool(tool("GEOAREA", "Geodetic\nArea", icon!("area"))),
                    ],
                },
            ]
        })
    }
}
