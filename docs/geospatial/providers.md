# Proveedores cartográficos

Servicios de mapas teselados: los mapas base de ESRI ArcGIS Online y CARTO
Voyager, más los servicios que añada el usuario. Las reglas están en
`crates/ocs_geo` (módulos `tiles` y `providers`); la red y la interfaz, en la
aplicación. Creado en la Fase 2 y actualizado en la Fase 8 (CARTO Voyager,
mapa por defecto, claves de acceso).

> Ver también: [architecture.md](architecture.md) (visión general),
> [map_engine.md](map_engine.md) (dibujo en el viewport) y
> [cache.md](cache.md) (caché).

## 1. Arquitectura

```
ocs_geo::providers  (sin red)            OpenCADStudio
───────────────────────────────          ─────────────────────────────────
ProviderConfig ──► Provider::new         app::geo_map   GEOMAP + diálogo
Provider::metadata_url() ───────────────► app::geo_map_tiles::fetch (hilo / fetch web)
Provider::apply_metadata(bytes) ◄────────
Provider::tile_url(TileId) ─────────────► app::geo_map_tiles::fetch
validate_tile(bytes) ◄───────────────────
ocs_geo::tiles::TileGrid  (niveles, tile_at, tiles_covering)
```

- El crate **no hace peticiones**: construye URL, interpreta respuestas y
  valida bytes. Todo se prueba sin conexión y funciona igual en escritorio y
  en web.
- El host descarga en segundo plano:
  - escritorio: `ureq` en un hilo propio, con el agente compartido
    (`network::agent`: certificados del sistema y proxy de Windows), límite de
    8 MB y 15 s;
  - web: el `fetch` del navegador ya existente
    (`image_model::fetch_url_bytes`, límite y tiempo propios).
- El resultado llega como mensaje de iced: **la interfaz nunca espera a la
  red**.

## 2. Interfaz común

| Necesidad | API |
|---|---|
| Metadatos del servicio | `Provider::metadata_url`, `Provider::apply_metadata`, `Provider::info()` → `ServiceInfo` |
| CRS | `TileGrid::crs_epsg` (wkid de ESRI traducido: `102100`/`102113`/`900913` → 3857) |
| Extensión geográfica | `ServiceInfo::full_extent`, `TileGrid::extent` |
| Niveles de zoom | `TileGrid::lods`, `min_level`, `max_level`, `level_for_resolution` |
| Resolución | `Lod::resolution` (unidades del CRS por píxel), `tile_span` |
| Descargar teselas | `TileGrid::tile_at`, `tiles_covering`, `Provider::tile_url`, `validate_tile` |
| Atribución | `Provider::attribution()` (`copyrightText` del servicio) |
| Errores | `ProviderError` (URL, servicio, metadatos, sin caché, CRS, tesela) |

**Nada se supone**: la rejilla (origen, tamaño de tesela, niveles y
resoluciones), el CRS y la atribución salen del `?f=json` de cada servicio. Un
servicio en EPSG:4326, o con teselas de 512 px, funciona sin cambios (hay
pruebas con rejillas no Mercator).

## 3. Servicios integrados

| Id | Servicio | Tipo | Estilo |
|---|---|---|---|
| `carto.voyager` | **CARTO Voyager** — *mapa por defecto* | XYZ | Calles |
| `esri.world_imagery` | World Imagery | ArcGIS MapServer | Aéreo |
| `esri.world_street_map` | World Street Map | ArcGIS MapServer | Calles |
| `esri.world_topo_map` | World Topographic Map (**Esri Topo**) | ArcGIS MapServer | Topográfico |
| `esri.world_hillshade` | Elevation/World_Hillshade | ArcGIS MapServer | Sombreado |

`ocs_geo::providers::builtin_providers()` los devuelve todos (primero ESRI,
después CARTO). El **mapa por defecto** es `DEFAULT_PROVIDER`
(`carto.voyager`): es el que se activa con `GEOMAP ON` o `GEOMAP TOGGLE`
cuando el dibujo aún no tiene mapa elegido, y el primero del desplegable
*Tipo de mapa* de la cinta.

**CARTO Voyager**: plantilla
`https://basemaps.cartocdn.com/rastertiles/voyager/{z}/{x}/{y}.png`,
rejilla Web Mercator estándar, niveles 0–20, PNG de 256 px, atribución
«© OpenStreetMap contributors © CARTO».

### Claves de acceso

Un proveedor XYZ puede llevar una clave (`ProviderConfig::api_key`), que se
envía en cada petición de tesela, codificada:

- donde la plantilla dice **`{key}`**, porque cada servicio da a su
  parámetro un nombre distinto. CARTO usa `?key={key}` (su documentación,
  carto.com/basemaps/apikey); otros usan `?apikey={key}`, etc.;
- si la plantilla no tiene `{key}`, se añade como `key=`;
- sin clave, el parámetro de la plantilla que contiene `{key}` se quita.

> Corrección en la fase S3: hasta entonces la clave se enviaba como
> `api_key=`, que CARTO no reconoce. Sus teselas mostraban «API KEY
> REQUIRED».

CARTO exige una clave en sus mapas base.

La clave se toma de tres fuentes; cada una sustituye a la anterior:

| Fuente | Cuándo se lee | Uso |
|---|---|---|
| 1. **Compilada en el programa**: variable `OCS_CARTO_API_KEY` del entorno de compilación (`option_env!`) | Al compilar | **Funciona en cualquier equipo** sin configurar nada: el ejecutable ya la lleva |
| 2. Variable `OCS_CARTO_API_KEY` al ejecutar | Al arrancar | Cambiar la clave sin recompilar (escritorio) |
| 3. Archivo del usuario `<config>/OpenCADStudio/geo_map_keys.json` (Windows: `%APPDATA%\OpenCADStudio\geo_map_keys.json`), `{ "carto.voyager": "<clave>" }` | Al arrancar | Clave propia de un usuario |

**Compilar con la clave.** Para que la clave no entre en el repositorio, se
pone en un `.cargo/config.toml` **fuera** de él. Cargo también lee la
configuración de las carpetas superiores. En este equipo está en
`C:\dev\OpenCadGis\.cargo\config.toml`:

```toml
[env]
OCS_CARTO_API_KEY = "<clave>"
```

También vale definir la variable antes de `cargo build`, por ejemplo en
la integración continua como secreto. Sin la variable, el programa compila
igual y CARTO funciona sin clave.

- **Dónde no se guarda**: ni en el código ni en el repositorio, ni en el
  dibujo (DWG/DXF) ni en la clave de la caché de teselas (que usa la URL sin
  clave). Así no se publica al compartir un dibujo o el código.
- **Atención**: una clave compilada viaja dentro del ejecutable y quien lo
  tenga puede extraerla. Es lo normal en una clave de cliente de mapas base.
  Conviene que sea una clave de solo lectura, restringida en el panel de
  CARTO, y no una clave con permisos de administración.
- Sin clave, CARTO responde a cada tesela con una imagen «API KEY
  REQUIRED».

Metadatos reales leídos el 2026-11-09 (copias recortadas a los campos técnicos
en `crates/ocs_geo/tests/fixtures/`):

| | Valor |
|---|---|
| CRS | wkid 102100, latestWkid 3857 → **EPSG:3857** |
| Tesela | 256 × 256 px, JPEG, 96 dpi |
| Niveles | 0–23 (resolución 156 543 m/px → 0,0187 m/px) |
| Origen | (−20 037 508,342787, 20 037 508,342787) |
| `exportTilesAllowed` | **false** |
| HTTP | `Cache-Control: max-age=86400`, `Access-Control-Allow-Origin: *` |

## 4. Tipos de servicio

| Tipo | Estado |
|---|---|
| ArcGIS MapServer (teselado) | ✅ |
| XYZ (`{z}/{x}/{y}`, rejilla Web Mercator estándar) | ✅ |
| WMTS 1.0.0 (KVP y RESTful) | ✅ |
| WMS 1.1.1 y 1.3.0 (pedido tesela a tesela) | ✅ |
| ArcGIS ImageServer, ArcGIS VectorTileServer | declarados en `ProviderKind`; `Provider::new` responde `Unsupported` |

Un MapServer sin caché de teselas (solo exportación dinámica) se rechaza con
`NotTiled`.

### Servicios OGC (WMS y WMTS)

La URL configurada es la dirección del servicio. Lo que se muestra se elige
con los parámetros habituales **en la propia URL**, así que no hace falta
ningún campo nuevo ni cambia el formato de `geo_map_providers.json`:

| Parámetro | WMTS | WMS | Si falta |
|---|---|---|---|
| Capa | `LAYER=` | `LAYERS=` (varias, separadas por comas) | La primera capa (WMS: la primera con nombre) |
| Estilo | `STYLE=` | `STYLES=` | El estilo por defecto (WMS: vacío) |
| Formato | `FORMAT=` | `FORMAT=` | PNG; si no lo ofrece, JPEG |
| Rejilla / CRS | `TILEMATRIXSET=` | `CRS=` o `SRS=` | WMTS: el conjunto en EPSG:3857, si no uno de un CRS del catálogo. WMS: EPSG:3857, si no EPSG:4326 |

Cualquier otro parámetro (`map=` de MapServer, una clave `apikey=`…) se envía
tal cual en cada petición.

- **WMTS** (`ocs_geo::providers::wmts`): se lee `GetCapabilities` (o el
  documento estático `…/WMTSCapabilities.xml` si la URL apunta a él). La
  rejilla sale del `TileMatrixSet`: CRS, esquina superior izquierda,
  tamaño de tesela y resolución de cada matriz
  (`ScaleDenominator × 0,28 mm`, en grados con 111 319,49 m/° para CRS
  geográficos). Las esquinas en EPSG:4326 vienen en orden latitud, longitud
  y se leen así. Si el servicio da una plantilla `ResourceURL` (RESTful) se
  usa; si no, `GetTile` KVP en la dirección que declara el servicio.
- **WMS** (`ocs_geo::providers::wms`): un WMS dibuja cualquier rectángulo,
  así que se le superpone una rejilla: la estándar Web Mercator con
  EPSG:3857, o una geográfica en EPSG:4326 (nivel 0 = dos teselas de 256
  px). Cada tesela es un `GetMap` de 256 × 256 con su `BBOX`. En 1.3.0 con
  EPSG:4326 el `BBOX` va en orden latitud, longitud; en 1.1.1 y con `CRS:84`,
  longitud primero. La extensión se limita a la de la capa. El CRS y la
  atribución se heredan de las capas padre.
- Los informes de excepción XML (`ServiceExceptionReport`,
  `ExceptionReport`) se muestran como error del servicio, tanto al leer la
  descripción como en una tesela que llega con HTTP 200.

## 5. Interfaz de usuario

### Comando `GEOMAP`

| Entrada | Efecto |
|---|---|
| `GEOMAP` | Abre **Proveedores cartográficos** |
| `GEOMAP AERIAL` · `ROAD` · `TOPO` · `HILLSHADE` | Elige el mapa ESRI de ese estilo y lo activa |
| `GEOMAP <id>` | Elige cualquier proveedor (`carto.voyager`, `esri.world_topo_map`, `user.mi_servidor`…) |
| `GEOMAP ON` / `OFF` / `TOGGLE` | Activa o desactiva el mapa (sin proveedor elegido: **CARTO Voyager**) |
| `GEOMAP REFRESH` | Recarga las teselas de la vista |
| `GEOMAP OPACITY n` / `TRANSPARENCY n` | Opacidad del mapa, 0–100 % |
| `GEOMAP ?` | Informa del mapa del dibujo |

Avisa si el dibujo aún no tiene CRS (`GEOCRS`).

### Diálogo

- **Mostrar mapa de fondo** y mapa del dibujo actual.
- **Lista de proveedores** con estado: ● leído, … conectando, ✕ error. Al
  seleccionar uno sin leer, se lee su descripción automáticamente.
- **Servicio**: tipo, URL, nombre, CRS, tamaño de tesela, niveles,
  origen, extensión, exportación sin conexión permitida y **atribución**.
- **Errores de conexión** visibles (HTTP, tiempo de espera, documento de
  error de ArcGIS, servicio sin caché…).
- **Tesela de prueba**: longitud, latitud y nivel → descarga la tesela con
  vista previa, formato y tamaño. Si el dibujo tiene GEODATA, se propone su
  punto de referencia.
- **Servicio personalizado**: nombre, tipo (ArcGIS MapServer / XYZ / WMS / WMTS) y URL; se
  valida y se guarda en `<config>/OpenCADStudio/geo_map_providers.json`.
  Los integrados no se pueden borrar.

La elección (proveedor, activado/desactivado y opacidad) es **por dibujo** y
se guarda en él (registro `OCS_GEOSPATIAL`, ver [project.md](project.md)).

## 6. Condiciones de uso

- **Atribución**: cada servicio declara su texto (`copyrightText`); la
  aplicación lo expone (`Provider::attribution`) y la Fase 3 lo mostrará sobre
  el mapa mientras esté visible.
- **Claves**: los mapas base de ESRI no las necesitan; CARTO admite una
  clave del usuario (ver «Claves de acceso»). Los tokens de ArcGIS siguen
  sin implementarse: un servicio que los exige responde con el error 499
  *Token Required*, que se muestra al usuario.
- **CARTO**: los mapas base de CARTO exigen su atribución, y su uso
  comercial o de alto volumen está sujeto a las condiciones de CARTO. Hay
  que revisarlas para el uso concreto.
- **Uso sin conexión**: los cuatro servicios declaran
  `exportTilesAllowed: false`. La caché de la Fase 4 debe limitarse a lo que
  permitan sus condiciones (caché de navegación con la caducidad que indica
  `Cache-Control`, sin descarga masiva para uso offline). **Hay que revisar
  los términos de ESRI** para el uso concreto (comercial o no) antes de
  distribuir.
- **Límite de peticiones**: en esta fase solo se piden descripciones y
  teselas sueltas, a mano. El control de concurrencia y la cancelación son la
  Fase 3/4.

## 7. Pruebas

| Prueba | Dónde | Resultado |
|---|---|---|
| Rejillas: Web Mercator, no Mercator, `tile_at`/`tile_extent`, cobertura de vista, bordes exactos, selección de nivel | `ocs_geo::tiles` | ✅ |
| Lectura de los 4 metadatos reales, wkid 102100 → 3857, 24 niveles, atribución, `exportTilesAllowed` | `ocs_geo::providers` | ✅ |
| URL de servicio (normalización), URL de tesela, documentos de error (499, 404), servicios sin caché, CRS desconocido | `ocs_geo::providers::arcgis` | ✅ |
| Plantillas XYZ, clave en `{key}` o como `key=`, CARTO Voyager integrado y por defecto | `ocs_geo::providers::xyz` | ✅ |
| WMTS: conjunto Web Mercator preferido, matrices ordenadas, esquinas lat/lon en EPSG:4326, plantilla RESTful y GetTile KVP, capa y estilo por URL, matrices con otra esquina descartadas | `ocs_geo::providers::wmts` | ✅ |
| WMS 1.1.1 (con DTD) y 1.3.0: capas anidadas, CRS heredado, EPSG:3857 preferido, orden de ejes del `BBOX`, extensión de la capa, varias capas | `ocs_geo::providers::wms` | ✅ |
| URL OGC, nombres de CRS (`urn:ogc…`, `CRS:84`, 900913…), informes de excepción | `ocs_geo::providers::ows` | ✅ |
| Validación de teselas por firma (JPEG/PNG/WebP, error JSON con HTTP 200) | `ocs_geo::providers` | ✅ |
| **Conexión y descarga reales** de los 4 servicios (tesela 16/29218/15266 de Boca del Río) | `crates/ocs_geo/tests/live_esri.rs` (`--ignored`) | ✅ |
| Comando GEOMAP, diálogo, llegada de metadatos y teselas, errores, proveedores personalizados | `app::geo_map` | ✅ |

```bash
cargo test -p ocs_geo
cargo test -p ocs_geo --test live_esri -- --ignored --nocapture
cargo test --lib geo_
```

Durante el desarrollo, las pruebas detectaron y se corrigió un error de
redondeo: un área justo sobre los bordes de una tesela pedía las 4 vecinas.

## 8. Ampliar con nuevos proveedores

Añadir un servicio **no toca el núcleo CAD ni el motor de mapas**:

- **Sin código**: diálogo *Proveedores de mapa* → *Servicio personalizado*
  (ArcGIS MapServer o XYZ). Se guarda en `geo_map_providers.json`.
- **Integrado**: una función más en `ocs_geo::providers` (como
  `carto_defaults()`) añadida a `builtin_providers()`. El motor
  (`app::geo_map_engine`) solo usa `Provider::grid()` y `Provider::tile_url()`.
- **Un tipo nuevo** (WMTS, WMS…): implementar sus reglas en un módulo de
  `ocs_geo::providers` (como `arcgis.rs` o `xyz.rs`) y añadir el caso en
  `Provider::new`, `metadata_url`, `apply_metadata` y `tile_url`.

## 9. Limitaciones

- ImageServer y VectorTileServer: declarados, sin implementar.
- WMS: solo en EPSG:3857 o EPSG:4326 (la rejilla superpuesta); una capa que
  solo ofrece otro CRS se rechaza con un mensaje claro.
- WMTS: las matrices con otra esquina u otro tamaño de tesela que la más
  gruesa se descartan (una rejilla tiene un solo origen); no se leen
  `TileMatrixSetLimits`, así que puede pedirse alguna tesela vacía en los
  bordes. Las dimensiones (p. ej. `Time`) usan su valor por defecto.
- WMS y WMTS se probaron a mano contra servidores reales (IGN de España y de
  Francia, Viena, NASA GIBS, USGS, terrestris); las pruebas automáticas usan
  documentos de ejemplo.
- Tokens de ArcGIS: sin implementar.
- Web: la descarga usa `fetch`; ESRI y CARTO permiten CORS, pero los
  servicios personalizados podrían no hacerlo. La compilación wasm32 no se ha
  verificado en este equipo (no está instalado el target).
