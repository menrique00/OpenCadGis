# Arquitectura del subsistema geoespacial

Visión general del subsistema geoespacial de OpenCADStudio tal como quedó al
terminar la Fase 8. Cada parte tiene su documento:

| Documento | Contenido |
|---|---|
| [crs_manager.md](crs_manager.md) | Sistemas de coordenadas, catálogo EPSG, UTM, transformaciones, validación frente a PROJ |
| [providers.md](providers.md) | Servicios de mapas (ESRI, CARTO), claves, proveedores propios |
| [map_engine.md](map_engine.md) | Dibujo del mapa en el viewport (WGPU), rendimiento |
| [cache.md](cache.md) | Caché de teselas en memoria y en disco (SQLite), modo sin conexión |
| [project.md](project.md) | Configuración guardada en el dibujo, georreferenciación |
| [gis.md](gis.md) | Importación/exportación SIG, raster georreferenciado, medición, retícula |
| [ui.md](ui.md) | Pestaña *Geospatial* de la cinta y diálogo *Geoespacial* |
| [surfaces.md](surfaces.md) | Superficies TIN desde CSV: motor, curvas de nivel, fases S1–S5 |
| [user_guide.md](user_guide.md) | Guía de uso |
| [architecture_audit.md](architecture_audit.md) | Auditoría inicial (Fase 0) y decisiones de partida |

> **Base actual: OpenCADStudio 2026.51** (`ea0f51e`). Esa versión reparte el
> programa en varios crates: los diálogos están en `crates/ocs_ui`, la caché
> y la georreferenciación en `crates/ocs_io`, el dibujo en `crates/ocs_render`,
> la cinta en `crates/ocs_commands` y el resto en `src/app/geo_*.rs`. La
> auditoría inicial conserva las rutas de 2026.45.

## 1. Principios

1. **Las coordenadas CAD no se tocan.** Asignar o cambiar un CRS, cambiar el
   CRS del mapa o mostrar un mapa son operaciones de metadatos. El mapa se
   reproyecta al CRS del dibujo, nunca al revés. Solo las órdenes explícitas
   de georreferenciación (`GEOREF POINT / 2P / TRANSFORM`) mueven entidades,
   y se pueden deshacer.
2. **El núcleo CAD no depende del subsistema.** Las reglas geoespaciales
   viven en un crate aparte (`ocs_geo`), sin iced, wgpu ni el modelo de
   documento. La aplicación lo usa a través de módulos `geo_*` propios.
3. **Una sola implementación por función.** Cinta, línea de comandos,
   diálogos y automatización (API REST, scripts) ejecutan los mismos
   comandos `GEO*`.
4. **La red nunca bloquea la interfaz.** Descargas, decodificación y mallas
   van en hilos de trabajo; los resultados llegan como mensajes de iced.
5. **Sin pseudocódigo.** Todo lo descrito está implementado y probado.

## 2. Capas

```
┌──────────────────────────── OpenCADStudio (aplicación) ─────────────────────────────┐
│ Interfaz   modules/geospatial (cinta) · ui/window/geo_crs, geo_map, geo_panel        │
│ Comandos   app/geo_crs  geo_map  geo_map_engine  geo_cache  geo_project              │
│            geo_georef  geo_gis  geo_tools  geo_panel                                 │
│ E/S        io/map_tiles (red) · io/tile_cache (SQLite) · io/gis_files · io/georef    │
│ Render     scene/pipeline: map_pipeline, upload_map_tiles (WGPU, tras el fondo)      │
│ Documento  XRECORD OCS_GEOSPATIAL · XDATA OCS_GIS (sin cambios en el modelo CAD)     │
└───────────────────────────────────────┬──────────────────────────────────────────────┘
                                        │ usa (API sin red, sin GPU)
┌───────────────────────────── crates/ocs_geo ────────────────────────────────────────┐
│ crs (catálogo, UTM, Transformer/proj4rs) · tiles (rejillas) · providers (ArcGIS,     │
│ XYZ, WMS, WMTS)                                                                      │
│ map (planificación, mallas reproyectadas) · cache (políticas) · geodesy · georef     │
│ gis (GeoJSON, Shapefile, GeoPackage/WKB, CSV, WKT .prj) · surface (TIN, curvas)      │
└──────────────────────────────────────────────────────────────────────────────────────┘
```

`ocs_geo` compila para escritorio y para web (sin código específico de
plataforma) y sus pruebas se ejecutan sin compilar la aplicación.

## 3. Flujo de un mapa de fondo

1. **CRS del dibujo** (`GEOCRS`): se guarda en el registro `OCS_GEOSPATIAL`
   del propio dibujo. El GEODATA de AutoCAD/Civil 3D se lee, pero no se
   escribe (ver [project.md](project.md)).
2. **Proveedor** (`GEOMAP`, por defecto CARTO Voyager): `ocs_geo::providers`
   da la rejilla, la URL de cada tesela y la atribución.
3. **Cada 100 ms**, mientras hay un mapa visible (`app::geo_map_engine`):
   - la vista dibujada por el renderer (`Scene::models.map_view`) y el CRS dan las
     teselas necesarias (`ocs_geo::map::plan_view`, del centro hacia fuera);
   - se piden las que faltan, como máximo 6 a la vez. Cada petición se
     sirve de la caché en disco o de la red, se decodifica y se convierte en
     una malla reproyectada al CRS del dibujo (`ocs_geo::map::tile_mesh`),
     todo en un hilo de trabajo;
   - las teselas llegadas se publican en `Scene::models.map_tiles`. Mientras cargan
     las finas, las gruesas en caché rellenan los huecos.
4. **Render**: `upload_map_tiles` sube solo las texturas nuevas y la pasada
   del mapa se dibuja tras el fondo y antes de las entidades. Las
   coordenadas usan doble-simple (alta + baja) para conservar la precisión
   de coordenadas UTM grandes.

## 4. Datos y persistencia

| Dato | Dónde | Formato |
|---|---|---|
| CRS del dibujo y del mapa, punto de referencia, proveedor, mapa sí/no, opacidad | En el dibujo: XRECORD `OCS_GEOSPATIAL` (DWG/DXF); archivo auxiliar `.ocsgeo.json` para otros formatos | ver [project.md](project.md) |
| Atributos SIG | XDATA `OCS_GIS` de cada entidad importada | ver [gis.md](gis.md) |
| CRS personalizados | Configuración del usuario y, si se usan, en el dibujo | JSON |
| Proveedores propios | `<config>/OpenCADStudio/geo_map_providers.json` | JSON |
| Claves de acceso | Compiladas desde el entorno de compilación (`OCS_CARTO_API_KEY`); se pueden sustituir con la variable al ejecutar o con `<config>/OpenCADStudio/geo_map_keys.json`. Nunca en el dibujo ni en el repositorio | — / JSON |
| Teselas | Caché SQLite en el directorio de caché del usuario | ver [cache.md](cache.md) |

Un dibujo sin datos geoespaciales se guarda exactamente como antes (sin
registro). Los lectores DWG/DXF que no conocen el registro lo conservan sin
interpretarlo.

## 5. Puntos de extensión

| Para añadir… | Se toca | No se toca |
|---|---|---|
| Un servicio de mapas | Diálogo (sin código) o `ocs_geo::providers::builtin_providers` | Motor de mapas, render, núcleo CAD |
| Un tipo de servicio (WMTS…) | Un módulo en `ocs_geo::providers` | Motor, render, núcleo CAD |
| Un sistema de coordenadas | Una entrada en `crs/catalog.json`, o un CRS personalizado del usuario | Código |
| Un formato SIG | Un lector en `ocs_geo::gis` y su caso en `geo_gis` | Núcleo CAD |
| Un botón de la cinta | `modules/geospatial` + etiqueta en `locale_catalog` y locales | Resto de la cinta |

## 6. Modificaciones fuera de los módulos geo

Todas son de integración (registro de comandos, mensajes, diálogos, una
pasada de render) y están listadas en cada documento de fase: render en
[map_engine.md](map_engine.md) §8, interfaz en [ui.md](ui.md) §4,
persistencia en [project.md](project.md). No se ha cambiado ninguna
estructura de entidad del modelo CAD.

## 7. Dependencias incorporadas

| Crate | Licencia | Uso | Plataforma |
|---|---|---|---|
| `proj4rs` 0.3 | MIT OR Apache-2.0 | Transformaciones de coordenadas (port de PROJ.4 en Rust puro) | todas |
| `rusqlite` 0.41 (`bundled`) | MIT | Caché de teselas en disco | escritorio |
| `roxmltree` 0.21 | MIT OR Apache-2.0 | Capacidades XML de WMS y WMTS (ya estaba en el árbol: no añade crates a `Cargo.lock`) | todas |

GDAL y PROJ (C) se evaluaron y se descartaron: requieren bibliotecas nativas
y no compilan para la web (ver [gis.md](gis.md) §6). Los formatos SIG y
GeoTIFF se leen con código propio y con las dependencias de imagen que ya
tenía el proyecto.

## 8. Validación (Fase 8)

| Área | Prueba | Resultado |
|---|---|---|
| CRS | 1485 puntos de PROJ 9.5.1 en 126 sistemas (catálogo y 120 zonas UTM), ida y vuelta, detección de zona y hemisferio | error máx. 0,5 µm; ver [crs_manager.md](crs_manager.md) |
| Mapa | Niveles de 80 m a 320 km, desplazamiento continuo de 30 km, coincidencia con el punto CAD | ver [map_engine.md](map_engine.md) |
| Rendimiento | 2,2 ms por paso de desplazamiento; ≤ 384 teselas en memoria; ≤ 88 texturas; peticiones contadas | ver [map_engine.md](map_engine.md), [cache.md](cache.md) |
| Final | Ninguna operación geo mueve las entidades (bits idénticos); CRS, mapa y opacidad sobreviven a guardar/abrir DWG y DXF; un dibujo con datos geo reabre con las mismas entidades que uno sin ellos; un dibujo sin datos geo no lleva registro; dibujar y deshacer funcionan en un dibujo georreferenciado | `app::geo_validation` |
| CAD | Toda la batería de pruebas de la aplicación | ver el informe de la Fase 8 |

```bash
cargo test -p ocs_geo                                   # motor geoespacial
cargo test -p ocs_geo --test validation_crs -- --nocapture
cargo test --lib geo_                                   # integración en la aplicación
cargo test --lib                                        # toda la aplicación
cargo test -p ocs_geo --test live_esri -- --ignored     # servicios reales (red)
```
