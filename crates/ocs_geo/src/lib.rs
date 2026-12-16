//! Geospatial engine for Open CAD Studio.
//!
//! A headless crate (no UI, no GPU, no drawing model) holding the pure
//! geospatial logic the application builds on:
//!
//! * [`cache`] — tile cache policy: lifetimes, cache-or-network decisions,
//!   offline use within the services' terms, eviction.
//! * [`crs`] — coordinate reference system catalogue, custom CRS, projection
//!   parameters, coordinate transformations and automatic UTM zone detection.
//! * [`tiles`] — tile grids: levels, resolutions, tile addressing and the
//!   tiles covering a view.
//! * [`map`] — map engine logic: the tiles a view needs and each tile's
//!   reprojected mesh in the drawing CRS.
//! * [`providers`] — map services (ArcGIS REST MapServer, XYZ): service
//!   descriptions, tile URLs, attribution, tile validation. Network-free:
//!   the host performs the requests.
//!
//! # Coordinate conventions
//!
//! Every public API in this crate uses one explicit axis order, whatever the
//! EPSG registry says about the authority axis order of a CRS:
//!
//! * **Geographic** CRS: `(longitude, latitude)` in **decimal degrees**
//!   (x = longitude/east, y = latitude/north).
//! * **Projected** CRS: `(X, Y)` = `(easting, northing)` in the CRS's linear
//!   unit (metres for every CRS of the built-in catalogue).
//!
//! Radians never cross the public API; the conversion to the radians that
//! `proj4rs` works in happens inside [`crs::Transformer`].
//!
//! # Design rule
//!
//! Nothing in this crate mutates drawing data. CAD entities stay in the
//! drawing's native CRS; transformations are applied on demand (display,
//! readouts) or by explicit user operations implemented in the host.

pub mod cache;
pub mod crs;
pub mod geodesy;
mod error;
pub mod georef;
pub mod gis;
pub mod map;
pub mod providers;
pub mod surface;
pub mod tiles;

pub use error::GeoError;
