use std::fmt;

/// Errors raised by the geospatial engine.
#[derive(Debug, Clone, PartialEq)]
pub enum GeoError {
    /// No CRS with this identifier in the catalogue.
    UnknownCrs(String),
    /// A PROJ definition string could not be parsed or initialised.
    InvalidDefinition { definition: String, reason: String },
    /// A coordinate is not finite or lies outside the valid domain of the
    /// operation (e.g. latitude beyond ±90°).
    InvalidCoordinate { x: f64, y: f64, reason: &'static str },
    /// The point lies outside the UTM domain (80°S – 84°N); the polar areas
    /// use UPS, which is not a UTM zone.
    OutsideUtm { latitude: f64 },
    /// The transformation itself failed for a coordinate.
    Transform(String),
    /// A custom CRS name is empty or already used.
    InvalidName(String),
    /// Catalogue (de)serialisation failed.
    Serialization(String),
}

impl fmt::Display for GeoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GeoError::UnknownCrs(id) => write!(f, "unknown coordinate system '{id}'"),
            GeoError::InvalidDefinition { definition, reason } => {
                write!(f, "invalid PROJ definition '{definition}': {reason}")
            }
            GeoError::InvalidCoordinate { x, y, reason } => {
                write!(f, "invalid coordinate ({x}, {y}): {reason}")
            }
            GeoError::OutsideUtm { latitude } => write!(
                f,
                "latitude {latitude}° is outside the UTM domain (80°S to 84°N)"
            ),
            GeoError::Transform(reason) => write!(f, "transformation failed: {reason}"),
            GeoError::InvalidName(reason) => write!(f, "invalid coordinate system name: {reason}"),
            GeoError::Serialization(reason) => write!(f, "catalogue serialisation failed: {reason}"),
        }
    }
}

impl std::error::Error for GeoError {}
