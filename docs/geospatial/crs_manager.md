# CRS Manager (Fase 1)

Motor de sistemas de referencia de coordenadas de OpenCADStudio. Vive en el
crate independiente **`crates/ocs_geo`** (módulo `ocs_geo::crs`), sin
dependencias de iced, wgpu ni del modelo de documento, para que:

- compile igual en escritorio y en web (wasm32);
- se pruebe en segundos con `cargo test -p ocs_geo`, sin compilar la
  aplicación completa;
- pueda reutilizarse desde plugins o herramientas de línea de comandos.

## 1. Convenciones (obligatorias en toda la API)

| Tipo de CRS | Orden de ejes | Unidades |
|---|---|---|
| Geográfico (p. ej. EPSG:4326) | `(longitud, latitud)` = (x, y) | grados decimales |
| Proyectado (p. ej. EPSG:32614, 3857) | `(X, Y)` = (este, norte) | unidad lineal del CRS (metros en todo el catálogo inicial) |

- Se usa **siempre** longitud primero, aunque el registro EPSG declare
  latitud primero para EPSG:4326. La conversión a radianes que exige `proj4rs`
  ocurre solo dentro de `Transformer`; los radianes nunca cruzan la API.
- Latitudes fuera de ±90° y valores no finitos se rechazan con
  `GeoError::InvalidCoordinate`.
- Un resultado sin imagen finita (p. ej. el polo en Web Mercator) devuelve
  `GeoError::Transform`; nunca se devuelve `NaN` o `inf`.
- Las coordenadas de las entidades CAD **no se modifican nunca** desde este
  crate: solo transforma los valores que recibe.

## 2. API

```rust
use ocs_geo::crs::{CrsCatalog, Transformer, utm_zone};

let cat = CrsCatalog::builtin();

// Consultar / buscar
let utm14 = cat.get("EPSG:32614").unwrap();      // también "32614", "UTM84-14N"
let hits  = cat.search("utm zone 14");            // por código, nombre o alias
let p     = utm14.parameters()?;                  // proyección, elipsoide, k0, x0, lon0…
let units = utm14.units()?;                       // "m", "degrees", …

// Transformar
let t = Transformer::from_ids(&cat, "EPSG:4326", "EPSG:32614")?;
let (e, n) = t.transform(-96.14, 19.13)?;         // (800878.943, 2117674.135)
let (lon, lat) = t.inverse().transform(e, n)?;
t.transform_points(&mut pts)?;                    // todo o nada

// Detección automática de zona UTM
let z = utm_zone(-96.14, 19.13)?;                 // 14N, EPSG:32614
```

| Tipo | Responsabilidad |
|---|---|
| `CrsDef` | Un CRS: `id` (`EPSG:n` o `USER:nombre`), `name`, `kind`, `proj` (cadena PROJ), `aliases`, `area`. Métodos `epsg()`, `units()`, `parameters()`. |
| `CrsCatalog` | Catálogo embebido + 120 zonas UTM WGS 84 generadas + CRS personalizados. `get`, `by_epsg`, `all`, `search`, `register_custom`, `remove_custom`, `custom_to_json`, `load_custom_json`. |
| `Transformer` | Transformación entre dos CRS: `new`, `from_ids`, `transform`, `transform_points`, `inverse`. Es `Clone` y no tiene estado mutable. |
| `UtmZone` / `utm_zone` | Zona, hemisferio, EPSG, meridiano central, etiqueta (`14N`) y código Autodesk (`UTM84-14N`). |
| `ProjectionParams` | Parámetros resueltos por PROJ para mostrarlos al usuario. |
| `GeoError` | Errores tipados (CRS desconocido, definición inválida, coordenada inválida, fuera de UTM…). |

## 3. Catálogo

Definido en `crates/ocs_geo/src/crs/catalog.json` (embebido en el binario):

| EPSG | Nombre | Notas |
|---|---|---|
| 4326 | WGS 84 | geográfico |
| 3857 | WGS 84 / Pseudo-Mercator | esfera de radio 6 378 137 m, `+nadgrids=@null` (definición estándar de cartografía web) |
| 32614 / 32615 / 32616 | WGS 84 / UTM 14N / 15N / 16N | explícitos según la especificación |
| 32601–32660, 32701–32760 | WGS 84 / UTM (todas las zonas) | generados al consultarlos |
| 6365 | Mexico ITRF2008 | preparación para sistemas ITRF de México (INEGI) |
| 6372 | Mexico ITRF2008 / LCC | cónica conforme de Lambert nacional |

- **Añadir un CRS**: una entrada más en `catalog.json`. La prueba
  `builtin_catalogue_definitions_all_parse_and_kinds_match` valida que la
  definición se interpreta y que su tipo (`geographic`/`projected`)
  coincide con la propia definición.
- **Alias Autodesk**: los nombres que AutoCAD escribe en el objeto GEODATA
  (`UTM84-14N`, `LL84`, `WGS84.PseudoMercator`) se aceptan en `get` y
  `search`, pensando en la Fase 5 (lectura del CRS de DWG existentes).
- **CRS personalizados**: `register_custom(nombre, cadena_proj)` valida la
  cadena con PROJ y deduce el tipo. Se guardan como JSON
  (`custom_to_json` / `load_custom_json`, carga atómica). Dónde guardarlos
  (preferencias de usuario o dibujo) se decide al integrar la interfaz.
- **Registro EPSG completo** (`crs::regional`): además del catálogo
  curado, `by_epsg` y `get` resuelven cualquiera de los ~5 800 sistemas
  proyectados y geográficos 2D vigentes de la base EPSG que `proj4rs` sabe
  ejecutar. Es el mismo catálogo que usa gis-rust
  (`regional_catalog.json.gz`, ~190 KB, generado con
  `tools/make_crs_catalog.py` desde el `proj.db` de PROJ): cada sistema
  lleva su área de uso (texto y rectángulo), los países donde se usa y una
  nota de precisión del datum. La cadena PROJ sale de `crs-definitions`
  (validada contra pyproj; el crate ya estaba en el árbol de dependencias de
  la aplicación) o, si no está, del propio catálogo. `proj4rs` no tiene
  rejillas: `+datum=NAD27` se sustituye por Clarke 1866 + el desplazamiento
  medio EPSG:1173 (~10 m) y se quitan los `+nadgrids=<archivo>` (queda el
  `+towgs84`).
- **Nombres EPSG y ESRI**: `regional::code_by_name` reconoce el nombre de
  cualquier sistema en ambas grafías (`NAD83 / UTM zone 14N` =
  `NAD_1983_UTM_Zone_14N`); lo usan `get` y la lectura de `.prj`.

### 3.1 Adivinar el CRS de unas coordenadas

`regional::suggest(puntos, referencia, límite)` (y `Dataset::guess_crs`)
convierte una muestra de hasta 24 puntos a WGS 84 con cada sistema del
catálogo del mismo tipo (grados → geográficos; el resto → proyectados) y se
queda con los que dejan el 90 % de los puntos dentro de su área de uso
(margen 0,25°). Ordena por:

1. distancia a la referencia (lon, lat) en tramos crecientes (< 50 km,
   < 150 km, < 350 km…), si hay referencia;
2. sistemas que no sean duplicados con ejes cambiados (`… (N-E)`);
3. datum moderno (WGS 84, ITRF, SIRGAS, ETRS89, GDA2020, NAD83(2011));
4. sin nota de precisión del datum;
5. UTM;
6. área de uso más pequeña (el más específico).

Sin referencia, unas coordenadas UTM encajan en la misma zona de cualquier
rejilla UTM del mundo: la sugerencia es ambigua y por eso se informan las
alternativas.

## 4. Detección automática de zona UTM

```
zona = floor((lon + 180) / 6) + 1        lon normalizada a [-180, 180)
EPSG = 32600 + zona  (lat ≥ 0, norte)
EPSG = 32700 + zona  (lat < 0, sur)
```

- Excepciones estándar de la cuadrícula UTM incluidas: suroeste de Noruega
  (32V se amplía hasta 3°E) y Svalbard (31X/33X/35X/37X).
- Dominio: 80°S – 84°N. Fuera de él `GeoError::OutsideUtm` (las zonas polares
  usan UPS, no UTM).
- El ecuador pertenece al hemisferio norte; un meridiano límite pertenece a
  la zona del este (−96° → zona 15).
- **Cuándo se ejecuta** (regla para la integración en el host): una sola vez,
  al georreferenciar o fijar la ubicación del dibujo, nunca al mover el
  cursor. Un dibujo conserva su CRS aunque cruce un límite de zona.

## 5. Transformaciones y precisión

Implementadas y probadas: 4326↔3857, 4326↔UTM, UTM↔3857 (y entre zonas UTM,
y hacia/desde EPSG:6372).

| Comprobación | Referencia independiente | Tolerancia |
|---|---|---|
| 4326 → 3857 | fórmula cerrada de Mercator esférico | 1 µm |
| 4326 → UTM en meridiano central | E = 500 000; N = k0·M(φ) (arco de meridiano, Snyder 3-21) | E 1 µm, N 1 mm |
| Hemisferio sur | falso norte 10 000 000 m | 1 mm |
| Ida y vuelta geográficas | punto original | 1e-9° (≈ 0,1 mm) |
| Ida y vuelta planas | punto original | 1 mm |
| UTM → 3857 directa vs. vía 4326 | composición | 1 mm |

Valores de referencia (Boca del Río, Veracruz, −96,14°, 19,13°):

| CRS | X | Y |
|---|---|---|
| EPSG:32614 | 800 878,943 m | 2 117 674,135 m |
| EPSG:3857 | −10 702 255,845 m | 2 170 247,303 m |

Error de ida y vuelta medido: < 1e-14° y < 1e-9 m.

### Validación frente a PROJ (Fase 8)

`crates/ocs_geo/tests/validation_crs.rs` compara ocs_geo con **PROJ 9.5.1**
(a través de pyproj), una implementación independiente. Los valores de
referencia están en `tests/fixtures/proj_reference.csv` y se regeneran con
`tests/fixtures/make_proj_reference.py`. Usan la misma definición PROJ.4 del
catálogo, así que miden la implementación y no la elección de datum.

| Comprobación | Puntos | Resultado |
|---|---|---|
| WGS 84 → cada sistema proyectado del catálogo (5 puntos en su área de uso EPSG) y las **120 zonas UTM** (norte y sur; 0,5°–83,5° N y 0,5°–79,5° S; meridiano central y ±2,9°) | 1485 puntos, 126 sistemas | error máximo **5·10⁻⁷ m** (directa) y **1,4·10⁻¹¹°** (inversa); tolerancia 1 mm / 10⁻⁸° |
| 4326 ↔ 3857 en valores exactos (ecuador, ±180°, límite de 85,0511°) | 5 | < 1 µm |
| 100 idas y vueltas seguidas (UTM de la zona y 3857) en una malla mundial de 4° × 6° | 2 600 | deriva < 10⁻⁹° |
| Zona detectada: meridiano central a ≤ 3°, hemisferio correcto (ecuador = norte), E y N dentro del rango UTM | 520 | ✅ |

Las excepciones de Noruega y Svalbard, los bordes de zona y la entrada no
válida están cubiertos por las pruebas unitarias de `crs::utm`.

## 6. Herramienta de prueba manual

```bash
cargo run -p ocs_geo --example crs -- utm -96.14 19.13
cargo run -p ocs_geo --example crs -- tf EPSG:4326 EPSG:32614 -96.14 19.13
cargo run -p ocs_geo --example crs -- info 32614
cargo run -p ocs_geo --example crs -- search utm 14
```

## 7. Integración en OpenCADStudio (interfaz)

### 7.1 Comando `GEOCRS`

| Entrada | Efecto |
|---|---|
| `GEOCRS` | Abre el **Administrador de sistemas de coordenadas** |
| `GEOCRS EPSG:32614` · `GEOCRS 32614` · `GEOCRS UTM84-14N` · `GEOCRS USER:Obra` | Asigna el CRS del dibujo |
| `GEOCRS ?` | Informa del CRS actual en la línea de comandos |
| `GEOCRS NONE` | Quita la asignación |

Se registra en el autocompletado mediante `inventory::submit!` desde su propio
módulo, sin tocar la lista central de comandos.

### 7.2 Diálogo

Diálogo de herramienta (no bloquea el dibujo; en escritorio abre en su propia
ventana) con:

- **CRS del dibujo** y **CRS de visualización** actuales, con su origen
  (asignado en la sesión, leído de GEODATA, o nombre de GEODATA no reconocido)
  y botones *Quitar*.
- **Selector en cascada región → país → sistema** (como en gis-rust y
  epa-rust): la primera columna lista las regiones del catálogo EPSG
  (Mundial, Norteamérica, Centroamérica y Caribe, Sudamérica, Europa…),
  más *Sugeridos para este dibujo* y *Personalizados*; la segunda, los
  países de la región con su número de sistemas (con filtro); la tercera,
  los sistemas del país con su área de uso, filtrables por texto y por tipo
  (todos / proyectados / geográficos).
- **Búsqueda global** por código EPSG, nombre, alias, país o zona sobre todo
  el catálogo (curado + personalizados + registro EPSG), con límite de 600
  filas.
- **Sugeridos para este dibujo**: al abrir el diálogo se calculan los
  sistemas que sitúan la extensión del dibujo dentro de su área de uso
  (§3.1), tomando como referencia la ubicación de otro dibujo abierto con
  CRS. Si el dibujo no tiene CRS, el diálogo se abre en esa lista con la
  primera sugerencia seleccionada (no se asigna sin pulsar *Asignar*). Si lo
  tiene, se abre en su región y país.
- **Detalles** del CRS seleccionado: identificador, nombre, tipo, ámbito,
  países, rectángulo del área de uso, nota del datum, alias, unidades, proyección, elipsoide, origen, factor de escala, falso
  origen y cadena PROJ. Botones *Asignar al dibujo* / *Usar para
  visualización*.
- **Detectar zona UTM** a partir de longitud/latitud (acepta coma decimal):
  selecciona la zona, pero **no la asigna** sin confirmación explícita.
- **Transformación de prueba**: del CRS del dibujo (WGS 84 si no hay) al CRS
  seleccionado, recalculada al escribir.
- **CRS personalizado**: nombre + definición PROJ; se valida antes de
  aceptarlo y se guarda en `<config>/OpenCADStudio/geo_custom_crs.json`
  (preferencias del usuario, disponible en todos los dibujos).

### 7.3 Estado y reglas

> Actualizado en la Fase 5: el CRS se guarda **en el dibujo** (XRECORD
> `OCS_GEOSPATIAL`), con deshacer y recuperación al abrir. Ver `project.md`.

- Si el dibujo no tiene registro propio, el CRS se toma del objeto
  **GEODATA** (código Autodesk como `UTM84-14N`, o nombre del WKT).
- **Asignar un CRS es solo metadato**: no modifica ninguna entidad. Para
  mover el dibujo a otro CRS está `GEOREF TRANSFORM`.
- La barra de estado muestra el código del CRS del dibujo.

### 7.4 Archivos

| Archivo | Cambio |
|---|---|
| `src/app/geo_crs.rs` | **nuevo**: estado, comando, lógica del diálogo y pruebas |
| `crates/ocs_ui/src/ui/window/geo_crs.rs` | **nuevo**: vista del diálogo |
| `src/app/mod.rs` | `mod geo_crs`, campo `geo`, `ModalKind::GeoCrs`, `Message::GeoCrs` |
| `src/app/update/mod.rs` | despacho del mensaje, cierre del diálogo y olvido del CRS en CLEAR |
| `src/app/view/modal.rs` | título y tamaño del diálogo |
| `src/app/view/mod.rs` | barra de estado usa `geo_status_label` |
| `src/app/geo_commands.rs` | llamada a `dispatch_geo` |
| `crates/ocs_ui/src/ui/window/mod.rs` | `pub mod geo_crs` |
| `crates/ocs_model/src/entities/object_data.rs` | `coordinate_system_name` pasa a `pub(crate)` |
| `src/app/tab_document.rs` | `note_document_loaded` olvida el CRS del documento sustituido |
| `locales/*/opencadstudio.ftl` | grupo `geo-crs` (español en es-ES; inglés provisional en los demás, como hace el proyecto con otros diálogos) |
| `Cargo.toml` | dependencia `ocs_geo` |

## 8. Dependencia incorporada

| Crate | Versión | Licencia | Motivo |
|---|---|---|---|
| `proj4rs` | 0.3.0, `default-features = false` | MIT OR Apache-2.0 | Transformaciones (port en Rust puro de PROJ.4; sin `build.rs`, compatible con wasm) |

Dependencias transitivas nuevas en `Cargo.lock`: `proj4rs-geodesic` 0.2.0
(Rust puro) y `console_log` 1.1.0 (**solo** en wasm32; reutiliza el
`web-sys 0.3.85` que el proyecto ya fija). `thiserror 2`, `serde` y
`serde_json` ya estaban en el árbol.

## 9. Limitaciones conocidas

- **Datum**: transformaciones 2D al estilo PROJ.4 con WGS 84 como pivote; sin
  rejillas, sin transformaciones dependientes de época. ITRF2008 se trata
  como equivalente a WGS 84 (`towgs84=0`), diferencia del orden de
  centímetros, aceptable para cartografía de fondo pero **no para geodesia
  de precisión**.
- Sin componente vertical (alturas elipsoidales u ortométricas).
- El catálogo es deliberadamente reducido; ampliarlo es añadir entradas JSON.
- Compilación para wasm32 **no verificada** todavía (el target no está
  instalado en el equipo de desarrollo); el crate no tiene código específico
  de plataforma.
- La asignación se guarda en el propio dibujo (XRECORD `OCS_GEOSPATIAL`, ver
  [project.md](project.md)). El diálogo se abre con GEOCRS o desde la pestaña
  *Geospatial* de la cinta (ver [ui.md](ui.md)).
