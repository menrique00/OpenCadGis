# Auditoría de arquitectura — Subsistema geoespacial de OpenCADStudio

**Fase:** 0 (inspección, sin cambios de código funcional)
**Rama:** `feature/geospatial`
**Base auditada:** `HakanSeven12/OpenCADStudio` @ `90af109` (versión `2026.45.0`)
**Fecha:** 2026-11-09

> Todo lo que este documento afirma sobre el código existente se comprobó en
> el repositorio (rutas y nombres verificados). Los nombres de módulos
> **nuevos** son propuestas y se marcan como tales.

---

## 1. Resumen ejecutivo

1. OpenCADStudio **no es un motor WGPU propio**: es una aplicación
   [iced](https://github.com/iced-rs/iced) (revisión fijada por git) cuyo
   viewport es un `shader::Primitive` de iced que maneja directamente
   `wgpu` (`src/scene/view/render.rs:368`, `src/scene/pipeline/mod.rs`).
   El mapa debe integrarse **como una pasada más de ese pipeline**, no como un
   widget aparte.
2. La aplicación compila para **escritorio y para web (wasm32 + WebGL2)**
   desde el mismo código. Toda dependencia nueva debe ser pura Rust o
   quedar detrás de `cfg(not(target_arch = "wasm32"))`.
3. **Ya existe** soporte parcial geoespacial que debe reutilizarse, no
   duplicarse:
   - Objeto DWG/DXF **GEODATA** (geolocalización nativa de AutoCAD/Civil 3D)
     leído **y escrito** por la librería `acadrust` (vía `opencaddocument`).
   - `Scene::geo_data()` (`src/scene/mod.rs:3720`), etiqueta de CRS en la
     barra de estado (`src/entities/object_data.rs:104`), marcador de
     geolocalización (`src/scene/scene_markers.rs:177`) y posición solar a
     partir de lat/long (`src/scene/view/render.rs:2489`).
   - Georreferencia de rásteres por GeoTIFF / world file (`src/io/georef.rs`).
   - Comando `GEOGRAPHICLOCATION` **listado en el menú y en la documentación
     pero sin implementar** (`src/ui/menu_bar.rs:367`,
     `docs/commands-reference.md:636`).
4. El renderizado ya resuelve el problema de **precisión a escala UTM**
   (coordenadas doble-simple `pos` + `pos_low`, cámara en `DVec3`,
   `view_proj_rte`). Las teselas deben usar exactamente ese mecanismo.
5. Los **plugins son procesos externos** (IPC sobre `ocs_plugin_api`), sin
   acceso al pipeline GPU. Por tanto el mapa de fondo **no puede ser un
   plugin**: debe vivir en el host. La lógica pura (CRS, teselas,
   proveedores) sí puede y debe aislarse en un crate independiente.

**Propuesta central:** un crate nuevo `crates/ocs_geo` (puro Rust, sin iced,
compatible con wasm, probado de forma aislada) + una integración delgada en
el host siguiendo las convenciones existentes (`scene/model/*_model.rs`,
`scene/pipeline/*_gpu.rs`, `io/*.rs`, `modules/<tab>/`).

---

## 2. Arquitectura actual

### 2.1 Estructura y tamaño

| Elemento | Detalle |
|---|---|
| Lenguaje / edición | Rust 2021, sin `rust-version`; CI usa `toolchain@stable`. Local: rustc 1.99.1 |
| Licencia | **GPL-3.0** — compatible con dependencias MIT/Apache-2.0 |
| Código | ~1 131 archivos `.rs`; `src/scene/mod.rs` ≈ 19 600 líneas, `src/scene/pipeline/mod.rs` ≈ 6 700 |
| Pruebas | ~5 370 `#[test]` + `tests/integration.rs` + ~30 benchmarks |
| Workspace | raíz `OpenCADStudio` + `crates/{ocs_plugin_api, ocs_save, ocs_web_worker, dwg-thumbnailer, dwg-thumbnailer-win}` |
| Destinos | Windows / Linux / macOS (wgpu: DX12, Vulkan, Metal, GL) y web (WebGL2, `Trunk.toml`) |

Dependencias externas propias del autor (fijadas por git `rev`):
`opencaddocument` (modelo DWG/DXF, reexporta `acadrust`), `opencadkernel`
(geometría/sólidos), `opencadgraph`, fork de `iced_aw`.

### 2.2 Capas de la aplicación

```
src/main.rs, src/lib.rs        arranque, CLI, selección de backend GPU (gpu_backend.rs)
src/app/                       estado de la app iced: update/, view/, commands/, command_driver/
src/modules/                   pestañas de la cinta (CadModule) + registry.rs
src/ui/                        widgets: ribbon/, statusbar, menu_bar, dock, modal, properties
src/scene/                     Scene (documento + cachés + vistas)
  ├─ convert/                  entidades DWG → modelos de render (acad_to_render, tessellate)
  ├─ model/                    modelos de render CPU (wire_model, image_model, hatch_model…)
  ├─ pipeline/                 recursos GPU (wire_gpu, image_gpu, hatch_gpu, text_gpu…)
  └─ view/                     camera, projection, transform, render (shader::Primitive)
src/entities/                  lógica por tipo de entidad (line, raster_image, civil, …)
src/io/                        importadores/exportadores, georef, red, web
src/plugin/ + app/plugin_host  runtime de plugins externos
src/shaders/*.wgsl             26 shaders WGSL
```

### 2.3 Renderizado (WGPU a través de iced)

- `src/scene/view/render.rs` — `impl shader::Primitive for Primitive`:
  `prepare` sube uniformes y buffers; `render` delega en
  `Pipeline::render` (`src/scene/pipeline/mod.rs:4444`).
- **Orden real de pasadas** (`Pipeline::render`):
  sombras → **pasada 1**: máscara de recorte, **fondo**
  (`background_pipeline`), sombreados (hatch) → **pasada 2: rásteres**
  (`gpu_images`, `image_gpu.rs` + `image.wgsl`) → alambres, círculos,
  elipses, texto, mallas 3D… → previsualizaciones → selección → ViewCube.
- **Caché de fotograma**: `render_signature(vp, …)` en `render.rs`; si la
  firma no cambia se activa `skip_geometry` y el fotograma se reduce a un
  *blit*. Cualquier capa nueva que cambie de forma asíncrona (teselas que
  llegan) **debe aportar su generación a la firma**.
- **Precisión**: los vértices llevan `pos` (f32) + `pos_low` (residuo f32)
  y la cámara guarda `target: DVec3` (`src/scene/view/camera.rs:35`) con
  `view_proj_rte` (relativo al ojo). Hay decenas de comentarios
  "UTM-scale" en el código: el autor ya trabaja con coordenadas grandes.
- Mundo **Z-arriba**; vista en planta = cámara mirando a −Z.

### 2.4 Rásteres (el componente más reutilizable)

- `ImageModel` (`src/scene/model/image_model.rs:87`): píxeles RGBA en
  `Arc<Vec<u8>>`, opacidad, `draw_depth` y **lista de vértices arbitraria**
  (`verts: Vec<ImageQuadVertex>`, ya usada para recortes en triángulos).
  Una malla de reproyección encaja sin cambiar el formato de vértice.
- `ImageGpu` (`src/scene/pipeline/image_gpu.rs`): textura + sampler +
  uniforme de opacidad por imagen; vértice con `pos_low`.
- Descarga remota: `fetch_remote` nativo **síncrono** con `ureq`
  (`image_model.rs:1250`, límite 32 MB, timeout 8 s, `network::agent` con
  verificador TLS del sistema y proxy de Windows). En web, `web_fetch`
  asíncrono con cola de resultados que se drena en el **sondeo de control de
  50 ms** (`src/app/update/mod.rs:1321`). Este patrón *cola + sondeo* es el
  modelo a seguir para las teselas.
- Cachés globales `OnceLock<Mutex<HashMap>>` por ruta/URL.

### 2.5 Entidades, capas y documento

- El documento es `document::*` (`opencaddocument`/`acadrust`), modelo fiel a
  DWG: entidades, tabla de capas, objetos (diccionarios, XRECORD, GEODATA…).
- Capas: lógica AutoCAD estándar en `src/app/layers.rs`, `layer_filters.rs`,
  `layer_groups.rs`. Son **capas CAD**; las capas cartográficas no deben
  mezclarse con ellas (ver §4).
- Coordenadas de entidades en f64 (WCS) + UCS (`src/app/helpers.rs:112`).

### 2.6 Persistencia y configuración

- Formatos de dibujo: DWG/DXF nativos, IFCCAD experimental; serialización
  compartida en `crates/ocs_save`.
- **GEODATA** (`acadrust`): estructura `GeoDataData` con `coordinate_type`,
  `design_point`, `reference_point` (lon/lat), `north_direction`,
  unidades, `coordinate_system_definition` (XML MapGuide en R2010+),
  `coordinate_system_wkt`, malla de transformación, campos Civil.
  Lectura en `dwg_stream_readers/.../objects.rs`, escritura en
  `dwg_stream_writers/.../objects.rs` y `dxf/writer/section_writer.rs`.
- XRECORD: soportado en lectura y escritura DWG.
- Preferencias de usuario: `src/config.rs::config_dir()` →
  `<config>/OpenCADStudio/` (con aislamiento para tests).

### 2.7 Interfaz

- Cinta: `src/modules/registry.rs::all_modules()` devuelve las pestañas
  (`DrawModule`, `ViewModule`, `InsertModule`…), cada una implementa
  `CadModule` (`crates/ocs_plugin_api/src/ribbon.rs:157`: `id`, `title`,
  `ribbon_groups`). Añadir una pestaña = un módulo + una línea en el registro.
- Barra de estado: ya recibe `geo_system` (`src/app/view/mod.rs:3391`).
- i18n: Fluent (`locales/<idioma>/opencadstudio.ftl`), macros `t!`/`tf!`.
  Toda cadena nueva necesita entrada de traducción.

### 2.8 Plugins

`docs/plugin-architecture.md`: paquetes `cdylib` **fuera de proceso**,
comunicación IPC, contrato estable `ocs_plugin_api`, datos de dominio en
XDATA, motores de dominio como crates `std` independientes ("Layer C").
No existe API para dibujar en el viewport desde un plugin. No hay plugins en
web.

---

## 3. Componentes reutilizables

| Necesidad del prompt | Componente existente | Uso |
|---|---|---|
| Persistir CRS / ubicación | GEODATA (`acadrust`), `Scene::geo_data()` | Fuente de verdad del CRS nativo; compatible con AutoCAD/Civil 3D |
| Mostrar CRS | `geo_system_label` + barra de estado | Ampliar con código EPSG |
| Dibujar teselas | `ImageModel` / `ImageGpu` / `image.wgsl` | Base del renderizado de teselas (mismo vértice RTE) |
| Precisión UTM | `pos`/`pos_low`, `WireModel::solid_f64`, `view_proj_rte` | Obligatorio para las mallas de teselas |
| HTTP nativo | `network::agent` (`ureq` + TLS de sistema + proxy) | Cliente de teselas y metadatos |
| HTTP web | `image_model::web_fetch` (fetch + Abort + límites) | Patrón para teselas en wasm |
| Asincronía → UI | cola + sondeo 50 ms en `app/update/mod.rs` | Notificar llegada de teselas y redibujar |
| Decodificar PNG/JPEG | crate `image` 0.25 (ya presente) | Teselas ESRI (JPEG/PNG) |
| Paralelismo | `rayon` (nativo) | Reproyección de mallas fuera del hilo de UI |
| GeoTIFF / world file | `src/io/georef.rs` | Fase 6 (rásteres georreferenciados) |
| Pestaña de cinta | `CadModule` + `modules/registry.rs` | Pestaña GEOSPATIAL |
| Comando existente | `GEOGRAPHICLOCATION` (sin implementar) | Punto de entrada de la Fase 5 |
| Preferencias | `config::config_dir()` | Proveedores personalizados, límites de caché |

---

## 4. Arquitectura propuesta

### 4.1 Mapeo de módulos conceptuales → código real

| Módulo conceptual | Ubicación propuesta | Notas |
|---|---|---|
| A. CRS Manager | `crates/ocs_geo/src/crs/` | Catálogo, `proj4rs`, UTM, convención de ejes |
| B. Map Engine (lógica) | `crates/ocs_geo/src/tiles/` | Esquemas de teselas, conjunto visible, LOD, malla de reproyección |
| B. Map Engine (GPU) | `src/scene/model/map_model.rs`, `src/scene/pipeline/map_gpu.rs` | Reutiliza el formato de `ImageGpu`; pasada tras el fondo |
| C. Map Providers | `crates/ocs_geo/src/providers/` (modelo + parseo) y `src/io/map_tiles.rs` (transporte) | El crate no hace red: recibe bytes |
| D. Geospatial Project | `src/scene/geo_project.rs` | Lee/escribe GEODATA + XRECORD de visualización |
| E. Spatial Services | `crates/ocs_geo/src/georef.rs` | Ajuste por 1–2 puntos (traslación/rotación/escala) |
| Caché | `src/io/tile_cache.rs` | Memoria (todas) + SQLite (solo nativo) |
| UI | `src/modules/geospatial/` | Pestaña GEOSPATIAL; comandos estilo AutoCAD |

### 4.2 Crate `crates/ocs_geo` (nuevo, "Layer C")

- `std` + `proj4rs` + `serde`. **Sin** iced, wgpu ni `document`.
- Compila a wasm; pruebas rápidas con `cargo test -p ocs_geo` sin compilar
  la aplicación completa (crucial dado el tamaño del crate raíz).
- API pública orientativa (se fijará en el diseño de la Fase 1):

```text
CrsId { Epsg(u32) | Proj(String) }
CrsDef { id, name, kind: Geographic|Projected, units, axis_order, proj: String }
CrsCatalog::{get, search_by_code, search_by_name, register_custom}
Transformer::new(from, to)?.forward(&mut [(f64,f64)])  // lon,lat en grados / X,Y en metros
utm_zone(lon, lat) -> UtmZone { zone, hemisphere, epsg }
TileMatrixSet, TileId{z,x,y}, visible_tiles(extent_in_provider_crs, px_size) -> Vec<TileId>
reprojection_mesh(tile, provider_crs -> drawing_crs, max_error) -> Vec<(xy, uv)>
```

### 4.3 Integración en el render (Fase 3)

1. `map_model.rs` mantiene, por viewport, el conjunto de teselas visibles
   con su malla ya reproyectada al CRS del dibujo (en f64 → `pos`/`pos_low`).
2. `map_gpu.rs` sube texturas (reutilización/LRU de texturas GPU) y dibuja en
   la **pasada 1, justo después de `background_pipeline` y antes de los
   sombreados**, sin escribir profundidad. Se cumple así el orden pedido:
   fondo → mapa → rásteres → entidades → selección → cursor.
3. `render_signature` incorpora la generación del mapa para que la llegada de
   una tesela invalide la caché de fotograma.
4. El cálculo de la extensión visible usa la cámara (`target`, `distance`,
   proyección) en el CRS del dibujo, se transforma al CRS del proveedor y se
   pide el nivel de zoom cuya resolución se acerca a la del píxel.
5. **Nunca** se modifica una coordenada de entidad: la reproyección se aplica
   solo a las mallas del mapa.

### 4.4 Descarga y caché (Fases 2 y 4)

- Nativo: un pequeño pool de hilos (`std::thread` + canal) con `ureq`
  (`network::agent`), límite de concurrencia, prioridad por distancia al
  centro de la vista y cancelación por "generación de vista". Sin `tokio`.
- Web: `fetch` con `AbortController`, siguiendo `web_fetch`.
- Resultados → cola → sondeo existente → `Scene` → redibujo.
- Caché en memoria LRU (todas las plataformas); disco **SQLite solo en
  nativo** (`rusqlite` con `bundled`) en `config_dir()/tile_cache.sqlite`, o
  mejor en el directorio de caché del sistema. Esquema según el prompt
  (proveedor, z, x, y, formato, imagen, fecha) + expiración.

### 4.5 Persistencia (Fase 5)

- **CRS nativo y ubicación → GEODATA**: es el mecanismo estándar del formato y
  ya tiene lectura/escritura. Se escribe `coordinate_system_wkt` y, para
  compatibilidad con AutoCAD, `coordinate_system_definition` (XML MapGuide).
- **Configuración de visualización** (proveedor, transparencia, CRS de
  visualización, capas activas) → XRECORD en un diccionario con nombre
  propio (p. ej. `OCS_GEOSPATIAL`) dentro del diccionario de objetos. Se
  conserva en DWG; AutoCAD lo ignora sin romper el archivo.
- Archivo auxiliar `.ocsgeo.json` solo para formatos sin objetos (p. ej.
  IFCCAD), si se confirma que no conservan XRECORD.
- Diferenciar explícitamente: **asignar CRS** (solo metadatos GEODATA) frente
  a **transformar entidades** (operación de edición con deshacer, explícita).

### 4.6 Interfaz (Fase 7)

- Nueva pestaña `GeospatialModule` (`src/modules/geospatial/`), registrada en
  `registry.rs` después de `ViewModule`.
- Comandos con los nombres que usan AutoCAD/Civil 3D, coherentes con el resto
  de la aplicación: `GEOGRAPHICLOCATION` (existente en menú), `GEOMAP`
  (Off/Aerial/Road/Hybrid), `GEOREMOVE`, `GEOMARKLATLONG`, más los propios
  (`GEOCRS`, `GEOCACHE`, `GEOPROVIDERS`).
- Atribución del proveedor visible en el viewport (obligatoria para ESRI).
- Lectura de coordenadas del cursor en lon/lat o UTM en la barra de estado
  (ya existe `cursor_world` y `geo_system`).

---

## 5. Archivos existentes que requerirán modificación

Ninguno se ha modificado en la Fase 0. Previsión por fase:

| Archivo | Fase | Motivo | Impacto |
|---|---|---|---|
| `Cargo.toml` | 1 | Añadir `crates/ocs_geo` al workspace y como dependencia | Bajo |
| `src/entities/object_data.rs` | 1 | Mostrar EPSG en `geo_system_label` | Bajo |
| `src/io/map_tiles.rs` *(nuevo)*, `src/io/mod.rs` | 2 | Cliente de metadatos/teselas | Bajo |
| `src/scene/pipeline/mod.rs` | 3 | Campo `map_gpu` + llamada de dibujo en la pasada 1 | **Medio** (archivo central) |
| `src/scene/view/render.rs` | 3 | Subida en `prepare`, generación en `render_signature` | **Medio** |
| `src/scene/mod.rs` | 3/5 | Estado geoespacial de la escena (proyecto geo) | Medio |
| `src/app/update/mod.rs` | 2/3 | Drenar la cola de teselas en el sondeo | Bajo |
| `src/app/view/mod.rs` | 3 | Suscripción mientras haya teselas pendientes; atribución | Bajo |
| `src/modules/registry.rs`, `src/modules/mod.rs` | 7 (mínimo en 2) | Pestaña GEOSPATIAL | Bajo |
| `src/ui/statusbar*` | 6 | Coordenadas geográficas del cursor | Bajo |
| `locales/*/opencadstudio.ftl` | todas | Cadenas nuevas | Bajo |
| `docs/commands-reference.md` | 5/7 | Documentar comandos | Bajo |

---

## 6. Dependencias recomendadas

| Crate | Uso | Plataforma | Licencia | Justificación |
|---|---|---|---|---|
| `proj4rs` | Transformaciones CRS | todas (puro Rust) | MIT/Apache-2.0 | Pedido por el prompt; soporta `longlat`, `merc`, `utm`, `tmerc`, `lcc`; compila a wasm |
| `crs-definitions` *(opcional)* | Catálogo EPSG → cadena PROJ | todas | MIT | Evita mantener un catálogo a mano; evaluar tamaño frente a un catálogo reducido embebido en JSON |
| `rusqlite` (`bundled`) | Caché de teselas en disco | **solo nativo** | MIT | Pedido por el prompt; compila SQLite en C (la cadena ya compila C/C++ por `meshopt`) |
| — (`ureq`, `image`, `serde_json`, `rayon`, `wasm-bindgen-futures`) | HTTP, decodificación, JSON, paralelismo | ya presentes | — | **Sin dependencias nuevas** para red ni imágenes |
| `gdal` *(futuro, opcional)* | SHP/GPKG/GeoTIFF avanzados (Fase 6) | solo nativo, feature opcional | MIT (binding) + GDAL MIT | Depende de librería C del sistema; no compila a wasm. Primero evaluar alternativas puras (`shapefile`, `geojson`, `tiff` ya presente vía `image`) |

**Descartados:** `tokio`/`reqwest` (duplicarían el cliente `ureq` y añaden un
runtime que la app no usa), `proj` (bindings C a PROJ, no wasm), widgets de
mapa externos o navegador embebido (contrarios al requisito de integrar en el
viewport).

Las versiones exactas, licencias transitivas y compatibilidad con rustc
estable se verificarán al incorporarlas (Fase 1 / Fase 4). No se actualizará
ninguna dependencia existente.

---

## 7. Riesgos técnicos

| # | Riesgo | Probabilidad / impacto | Mitigación |
|---|---|---|---|
| R1 | ~~Repositorio en OneDrive: `target/` se sincronizaría y OneDrive bloquea archivos~~ | **Resuelto** | Clon movido a `C:\dev\OpenCadGis\OpenCADStudio` |
| R2 | **Tiempo de compilación** del crate raíz (≈1 100 archivos) | Alta / Medio | Lógica en `ocs_geo` con tests propios; compilar el crate raíz solo en hitos |
| R3 | **Divergencia con upstream** (versiones semanales, archivos centrales de 6–20 mil líneas) | Alta / Medio | Cambios mínimos y localizados en archivos centrales; rebase frecuente |
| R4 | Caché de fotograma (`skip_geometry`) oculta teselas recién llegadas | Segura si se olvida / Medio | Generación del mapa en `render_signature` |
| R5 | Precisión f32 a escala UTM (fluctuaciones de teselas) | Media / Alto | Usar `pos`/`pos_low` y RTE como `ImageGpu` |
| R6 | Deformación al reproyectar 3857 → UTM | Segura / Medio | Malla subdividida adaptativa (error < ½ píxel); pruebas numéricas |
| R7 | **Nombres de CRS de Autodesk** (`UTM84-14N`) en GEODATA ≠ EPSG | Alta / Medio | Tabla de correspondencia Autodesk ↔ EPSG para el catálogo inicial; leer también WKT |
| R8 | GEODATA: el lector de `acadrust` **no lee la malla** de transformación, aunque el escritor sí la escribe → se perdería al guardar un DWG de AutoCAD que la tenga | Media / Medio | Documentar; no reescribir GEODATA salvo cambio del usuario; proponer corrección upstream |
| R9 | Web: CORS de los servicios de teselas, sin SQLite, un solo hilo | Media / Medio | Caché solo en memoria en web (o IndexedDB más adelante); verificar CORS de ESRI |
| R10 | **Condiciones de uso de ESRI** (atribución, uso comercial, almacenamiento offline/caché masiva) | Media / Alto (legal) | Revisar los términos antes de la Fase 4; atribución visible; caché acotada; precarga masiva desactivada por defecto |
| R11 | Vistas 3D / perspectiva y viewports de layout | Media / Medio | Fase 3: solo espacio modelo en planta; 3D y layouts después |
| R12 | Impresión/PDF no incluirá el mapa | Segura / Bajo | Fuera de alcance inicial; documentarlo |
| R13 | Comprobación de cadenas i18n | Media / Bajo | Añadir claves en `locales/` con cada cadena |
| R14 | Compilación bloqueada en este entorno (ver §9) | — | Autorizar `cargo` para el repositorio |

---

## 8. Estrategia de integración

1. **Aislar primero, integrar después**: toda la matemática (CRS, UTM,
   teselas, mallas) en `ocs_geo` con pruebas unitarias antes de tocar el
   host.
2. **Integración delgada en el host**: los archivos centrales solo reciben
   ganchos (un campo, una llamada, una entrada en la firma); la lógica vive en
   archivos nuevos.
3. **GEODATA como fuente de verdad** del CRS nativo: interoperabilidad con
   AutoCAD/Civil 3D en lugar de un formato propio.
4. **Coordenadas CAD intactas**: la reproyección solo afecta a las mallas del
   mapa; transformar entidades es una operación explícita con deshacer.
5. **Incremental y verificable**, por hitos:
   - H1 (Fase 1): `ocs_geo` con CRS, UTM y pruebas (Boca del Río → 14N /
     EPSG:32614; ida y vuelta 4326↔3857↔UTM).
   - H2 (Fase 2): cliente ArcGIS REST que lee `?f=json`, obtiene `tileInfo`,
     extensión y atribución reales y descarga una tesela.
   - **H3 (Fase 3, hito principal)**: dibujo en EPSG:32614 con World Imagery
     de fondo y una línea CAD coincidiendo con una calle de Boca del Río.
   - H4+ caché SQLite, georreferenciación, GIS, UI completa.
6. Cada fase: compilar, `cargo test` (al menos los tests afectados + los de
   `ocs_geo`), documentar e informar antes de seguir.

---

## 9. Estado del entorno de compilación

- Toolchain: `~/.cargo/bin` (rustc 1.99.1), **no está en el `PATH`** de la
  shell.
- `cargo fetch` completado correctamente (todas las dependencias descargadas).
- **No se ha ejecutado una compilación de referencia**: el entorno de esta
  sesión bloqueó `cargo check` (ejecuta scripts `build.rs` de código
  externo). Debe autorizarse antes de la Fase 1.
- Ubicación del repositorio: `C:\dev\OpenCadGis\OpenCADStudio` (fuera de
  OneDrive; `target/` puede quedar en su sitio por defecto).

---

## 10. Decisiones que requieren aprobación

1. Crear el crate `crates/ocs_geo` (en lugar de un módulo dentro de `src/`).
2. GEODATA como persistencia del CRS + XRECORD `OCS_GEOSPATIAL` para la
   visualización.
3. Dependencias iniciales: `proj4rs` (Fase 1) y `rusqlite` solo nativo (Fase 4).
4. Alcance inicial del mapa: espacio modelo, vista en planta; web con caché en
   memoria.
5. ~~Ubicación del clon fuera de OneDrive.~~ Hecho: `C:\dev\OpenCadGis\OpenCADStudio`.
