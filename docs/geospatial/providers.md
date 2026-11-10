# Proveedores cartográficos (Fase 2)

Integración de servicios de mapas teselados, empezando por los mapas base de
ESRI ArcGIS Online. El motor está en `crates/ocs_geo` (módulos `tiles` y
`providers`); la red y la interfaz, en la aplicación.

> El **dibujo del mapa en el viewport** es la Fase 3 (motor de mapas WGPU).
> En esta fase se eligen, se leen y se comprueban los servicios, y se
> descargan teselas de prueba.

## 1. Arquitectura

```
ocs_geo::providers  (sin red)            OpenCADStudio
───────────────────────────────          ─────────────────────────────────
ProviderConfig ──► Provider::new         app::geo_map   GEOMAP + diálogo
Provider::metadata_url() ───────────────► io::map_tiles::fetch (hilo / fetch web)
Provider::apply_metadata(bytes) ◄────────
Provider::tile_url(TileId) ─────────────► io::map_tiles::fetch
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

| Id | Servicio | Estilo |
|---|---|---|
| `esri.world_imagery` | World Imagery | Aéreo |
| `esri.world_street_map` | World Street Map | Calles |
| `esri.world_topo_map` | World Topographic Map | Topográfico |
| `esri.world_hillshade` | Elevation/World_Hillshade | Sombreado |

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
| WMS, WMTS, ArcGIS ImageServer, ArcGIS VectorTileServer | declarados en `ProviderKind`; `Provider::new` responde `Unsupported` |

Un MapServer sin caché de teselas (solo exportación dinámica) se rechaza con
`NotTiled`.

## 5. Interfaz de usuario

### Comando `GEOMAP`

| Entrada | Efecto |
|---|---|
| `GEOMAP` | Abre **Proveedores cartográficos** |
| `GEOMAP AERIAL` · `ROAD` · `TOPO` · `HILLSHADE` | Elige el mapa ESRI de ese estilo y lo activa |
| `GEOMAP <id>` | Elige cualquier proveedor (p. ej. `user.mi_servidor`) |
| `GEOMAP ON` / `OFF` | Activa o desactiva el mapa (ON sin proveedor = aéreo) |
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
- **Servicio personalizado**: nombre, tipo (ArcGIS MapServer / XYZ) y URL; se
  valida y se guarda en `<config>/OpenCADStudio/geo_map_providers.json`.
  Los integrados no se pueden borrar.

La elección (proveedor y activado/desactivado) es **por dibujo**, en el mismo
almacén de sesión que el CRS. Se olvida al sustituir el documento y se
guardará en el dibujo en la Fase 5.

## 6. Condiciones de uso

- **Atribución**: cada servicio declara su texto (`copyrightText`); la
  aplicación lo expone (`Provider::attribution`) y la Fase 3 lo mostrará sobre
  el mapa mientras esté visible.
- **Sin claves API**: los mapas base públicos no las necesitan. No se ha
  añadido ninguna clave ni credencial. La autenticación (tokens de ArcGIS)
  queda prevista como trabajo futuro: un servicio que la exige responde con
  el error 499 *Token Required*, que se muestra al usuario.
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
| Plantillas XYZ | `ocs_geo::providers::xyz` | ✅ |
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

## 8. Limitaciones

- Sin renderizado en el viewport (Fase 3), sin caché (Fase 4), sin
  persistencia en el dibujo (Fase 5).
- ESRI sirve imágenes de relleno («datos no disponibles») con HTTP 200 en
  zonas o niveles sin datos; no se distinguen todavía de una tesela real.
- Web: la descarga usa `fetch`; los servicios de ESRI permiten CORS
  (`Access-Control-Allow-Origin: *`), pero los servicios personalizados
  podrían no hacerlo.
- La lectura de prueba en web y la compilación wasm32 no se han verificado en
  este equipo (no está instalado el target).
