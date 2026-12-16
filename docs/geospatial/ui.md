# Interfaz GEOSPATIAL (Fase 7)

Todas las funciones geoespaciales se integran en la interfaz existente de
OpenCADStudio:

- una **pestaña de la cinta**, *Geospatial*, que usa el mismo mecanismo que
  las demás (`CadModule` en `crates/ocs_commands/src/modules/geospatial/mod.rs`, registrada en
  `crates/ocs_commands/src/modules/registry.rs` después de *View*);
- los diálogos que ya existían: **Sistema de coordenadas** (GEOCRS) y
  **Proveedores de mapa** (GEOMAP);
- **un único diálogo nuevo**, *Geoespacial*, con tres pestañas: Capas, Caché
  de teselas y Geolocalización.

No hay una interfaz paralela. **Cada botón ejecuta un comando GEO**, así que
la cinta, la línea de comandos y la automatización comparten la misma
implementación y los mismos mensajes. El diálogo también ejecuta los comandos
cuando existen (`GEOMAP`, `GEOCACHE`, `GEOZOOM`, `DRAWORDER`), de modo que
sus acciones quedan registradas en la línea de comandos.

## 1. Pestaña *Geospatial*

| Grupo | Botón | Comando |
|---|---|---|
| **Map** | Proveedores de mapa | `GEOMAP` (diálogo: proveedor, servicios propios) |
| | Tipo de mapa ▾ (Ortofoto / Calles / Topográfico / Sombreado) | `GEOMAP AERIAL` · `ROAD` · `TOPO` · `HILLSHADE` |
| | Mapa sí/no | `GEOMAP TOGGLE` |
| | Actualizar mapa | `GEOMAP REFRESH` |
| | Transparencia | `GEOLAYERS MAP` (pestaña Capas) |
| **Coordinate System** | Sistema de coordenadas | `GEOCRS` (CRS del dibujo y del mapa, búsqueda, código EPSG, detección UTM, transformación de prueba, CRS personalizados) |
| | CRS actual | `GEOCRS ?` |
| | Detectar UTM | `GEOINFO CENTER` (zona UTM del centro de la vista) |
| | Georreferenciar | `GEOREF` (uso de POINT / 2P / TRANSFORM) |
| **Layers** | Capas geo | `GEOLAYERS` |
| **Cache** | Caché de teselas | `GEOCACHE` (pestaña Caché) |
| | Modo sin conexión | `GEOCACHE OFFLINE` (alterna) |
| **Geolocation** | Ir a ubicación | `GEOLOCATE` (pestaña Geolocalización) |
| | Coordenadas de punto | `GEOINFO` (designar puntos) |
| **GIS** | Importar datos SIG | `GEOIMPORT` → selector de archivo |
| | Imagen georreferenciada | `GEOIMAGE` → selector de archivo |
| | Exportar GeoJSON | `GEOEXPORT` → diálogo Guardar |
| | Atributos SIG | `GEOATTR` |
| | Retícula / Quitar retícula | `GEOGRID` / `GEOGRID ERASE` |
| **Measure** | Distancia y área geodésicas | `GEODIST` / `GEOAREA` |

Iconos propios en `assets/icons/geo/`, con el estilo de la aplicación
(16 × 16, trazo de 1 px, blanco con acentos azul y amarillo). Las etiquetas
se traducen por el mismo catálogo que el resto de la cinta (grupo Fluent
`geo-ribbon`).

## 2. Diálogo *Geoespacial*

### Capas (`GEOLAYERS`)

| Capa | Visibilidad | Transparencia | Orden |
|---|---|---|---|
| **Mapa de fondo** (proveedor) | `GEOMAP ON/OFF` | **Opacidad** 0–100 % → `GEOMAP OPACITY n` | Siempre detrás de todo |
| **Imágenes raster** (cada `RasterImage` del espacio modelo) | Ocultar / mostrar la entidad | *Fade* de la imagen 0–100 % | **Delante / Detrás** (`DRAWORDER`) |
| **Capas SIG** (`GIS-*`, `GEO-*`, o con XDATA `OCS_GIS` / `OCS_GEOGRID`) con su número de objetos | Capa activada / desactivada | Transparencia de la capa | — |

- Los deslizadores aplican el valor **al soltar**: un paso de deshacer y no
  uno por píxel.
- Las capas y los raster cambian el dibujo (se pueden deshacer y se guardan).
  La opacidad del mapa se guarda en el registro `OCS_GEOSPATIAL`.
- **La opacidad del mapa ya se aplica al dibujarlo.** Desde la Fase 5 se
  guardaba, pero no se usaba; ahora cada tesela publicada la lleva.

### Caché de teselas (`GEOCACHE`)

Espacio en disco, teselas almacenadas y caducadas, límite, desglose por
proveedor, aciertos y descargas de la sesión, y ruta del archivo. Acciones:
modo sin conexión, límite en MB, quitar caducadas y vaciar caché, que
ejecutan `GEOCACHE OFFLINE / LIMIT / PURGE / CLEAR`. `GEOCACHE ?` sigue
informando en la línea de comandos.

### Geolocalización (`GEOLOCATE`)

- CRS del dibujo y **centro de la vista** en lon/lat y zona UTM.
- **Longitud/latitud** → *Centrar mapa*, que ejecuta `GEOZOOM lon lat tamaño`.
- **Coordenadas UTM** (este, norte, zona como `14N`) → se convierten a
  lon/lat y se centra. Valen en cualquier zona, no solo en la del dibujo.
- **Coordenadas del cursor**: la barra de estado muestra siempre la
  latitud/longitud del cursor; *Designar puntos* cierra el diálogo y arranca
  `GEOINFO`.
- `GEOLOCATE lon lat [tamaño]` centra directamente, sin el diálogo.

### Sistema de coordenadas (GEOCRS): *Transformar dibujo*

El diálogo GEOCRS ya tenía la búsqueda, el código EPSG, la detección UTM y la
transformación de prueba. En la Fase 7 añade el botón **Transformar dibujo**:
con el CRS del dibujo asignado y otro CRS seleccionado, ejecuta
`GEOREF TRANSFORM <id>`, que mueve el dibujo al nuevo CRS con un movimiento
rígido (traslación, giro y escala) y lo rechaza si el residuo supera 0,01
unidades. Es una operación explícita. El diálogo muestra el resultado o el
motivo del rechazo.
Cambiar solo el CRS asignado (`GEOCRS <id>`) **nunca** modifica las
coordenadas de las entidades.

## 3. Selectores de archivo

`GEOIMPORT`, `GEOIMAGE` y `GEOEXPORT` **sin argumentos** (como desde la cinta)
abren el selector del sistema con los filtros de cada formato, y después
ejecutan el comando con la ruta elegida. Con una ruta escrita, el comando
funciona como antes; así lo usan los scripts y la automatización. En la
versión web, sin rutas, muestran su uso.

## 4. Archivos modificados fuera de los módulos geo

| Archivo | Cambio | Motivo |
|---|---|---|
| `crates/ocs_commands/src/modules/registry.rs`, `crates/ocs_commands/src/modules/mod.rs` | una línea cada uno | Registrar la pestaña, como indica el propio registro |
| `src/locale_catalog.rs` | 30 entradas `geo-ribbon` | Traducción de las etiquetas de la cinta (tabla de texto origen → id) |
| `src/app/mod.rs`, `update/mod.rs`, `view/modal.rs`, `ui/window/mod.rs` | variante de diálogo y de mensaje | Igual que GEOCRS y GEOMAP |

## 5. Pruebas

| Prueba | Dónde |
|---|---|
| Cada botón de la pestaña ejecuta un comando conocido; ids únicos; pestaña tras *View* | `app::geo_panel` |
| Los comandos abren el diálogo en su pestaña y se cierra limpio | `app::geo_panel` |
| Capas: mapa (opacidad al soltar, apagar), capa SIG (desactivar, 50 % de transparencia) | `app::geo_panel` |
| Raster: *fade*, ocultar, orden, deshacer | `app::geo_panel` |
| Caché: sin conexión, límite | `app::geo_panel` |
| Geolocalización por lon/lat y por UTM de otra zona, error de zona, designar punto | `app::geo_panel` |
| Opacidad en las teselas, `TRANSPARENCY`, `TOGGLE`, `REFRESH` | `app::geo_map_engine` |
| Todas las etiquetas del diálogo están en el catálogo | `ui::window::geo_panel` |
| *Transformar dibujo* en GEOCRS reproyecta y lo notifica | `app::geo_panel` |
