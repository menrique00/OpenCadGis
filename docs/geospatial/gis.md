# Funciones GIS e interoperabilidad (Fase 6)

Importación de datos GIS vectoriales y raster, retícula de coordenadas,
consulta y medición sobre el elipsoide, y exportación geográfica. Todo
funciona sin dependencias nuevas y sin GDAL (ver §6).

| Módulo | Contenido |
|---|---|
| `ocs_geo::gis` (crate, sin interfaz) | Modelo de datos GIS y lectores/escritores: `geojson`, `csv`, `shp`, `wkb` (incluido el blob GeoPackage), `prj` (WKT → CRS) |
| `ocs_geo::geodesy` | Distancia geodésica (Vincenty) y área elipsoidal (proyección equivalente LAEA) |
| `src/app/geo_files.rs` | Archivos en disco: archivos compañeros del Shapefile y SQL de GeoPackage (solo escritorio) |
| `crates/ocs_io/src/io/georef.rs` | Georreferencia raster existente, ampliada con el CRS de las GeoKeys / `.prj` y PixelIsPoint |
| `src/app/geo_gis.rs` | `GEOIMPORT`, `GEOATTR`, `GEOEXPORT` |
| `src/app/geo_tools.rs` | `GEOIMAGE`, `GEOGRID`, `GEODIST`, `GEOAREA`, `GEOINFO` interactivo, lon/lat del cursor |

## 1. Formatos

### Vectoriales — `GEOIMPORT <archivo> [LAYER nombre] [CRS id] [X col Y col [Z col]]`

| Formato | Lectura | CRS de origen |
|---|---|---|
| **GeoJSON** (`.geojson`, `.json`) | FeatureCollection, Feature o geometría suelta; Point/Multi*, LineString, Polygon con huecos, GeometryCollection; Z | WGS 84 (RFC 7946); también el miembro `crs` anterior al RFC (`EPSG:…`, `urn:ogc:def:crs:EPSG::…`, `CRS84`). Sin miembro `crs` y con coordenadas fuera del rango de grados: desconocido (se adivina) |
| **Shapefile** (`.shp` + `.dbf` + `.prj` + `.cpg`) | Point, MultiPoint, PolyLine, Polygon y sus variantes Z/M (M se descarta); anillos agrupados por orientación (exterior horario, huecos dentro de su exterior); dBase III: C, N, F, L, D | `.prj` (WKT ESRI) |
| **GeoPackage** (`.gpkg`) | Todas las tablas de entidades (`gpkg_contents`), geometría WKB/EWKB/ISO Z-M | `gpkg_spatial_ref_sys` (código EPSG o definición WKT) |
| **CSV / TXT** con X/Y | Separador `,` `;` tabulador o `|`; comillas RFC 4180; coma decimal con `;` / tabulador; columnas por nombre (`x/y`, `lon/lat`, `este/norte`, `easting/northing`, `cota/z`…) o indicadas | Columnas lon/lat o valores en grados → WGS 84; si no, desconocido (se adivina) |

Texto del `.dbf`: UTF-8 si es válido o si lo declara el `.cpg`; si no,
Latin-1 / Windows-1252, que son las codificaciones habituales.

### WKT de sistemas de coordenadas (`.prj`, GeoPackage)

En este orden:

1. `AUTHORITY["EPSG", n]` o `ID["EPSG", n]`.
2. Nombres conocidos: `WGS_1984_UTM_Zone_14N`, `WGS 84 / UTM zone 14N`,
   `ETRS89 / UTM zone 30N`, `GCS_WGS_1984`, `…Web_Mercator…`; después,
   el nombre de cualquier sistema del registro EPSG completo en grafía EPSG
   o ESRI (`NAD_1983_UTM_Zone_14N`, `ETRS_1989_UTM_Zone_31N`…).
3. Definición PROJ construida con los parámetros: Transverse Mercator,
   Lambert Conformal Conic 1SP/2SP y Mercator; elipsoide del WKT y unidad
   lineal (p. ej. pies US → `+to_meter`). Se registra como CRS
   personalizado.

No se modelan desplazamientos de datum: ETRS89, NAD83, ITRF y SIRGAS se
tratan como WGS 84, con diferencias menores de 1 m.

El catálogo añade **ETRS89 (EPSG:4258) y ETRS89 / UTM 28N–31N
(EPSG:25828–25831)** para España y Portugal.

### Raster — `GEOIMAGE <imagen> [CRS id] [FORCE]`

- **Georreferencia** (lo que ya tenía `IMAGE`): etiquetas GeoTIFF
  (ModelTransformation o PixelScale + Tiepoint) o archivo de mundo junto a
  la imagen (`.tfw`, `.jgw`, `.pgw`, `.wld`…).
- **Proyección** (nuevo): `ProjectedCSTypeGeoKey` / `GeographicTypeGeoKey`
  del GeoKeyDirectory, o un `.prj` junto a la imagen. Se aplica también
  `PixelIsPoint` (GeoKey 1025), que el código marcaba como pendiente; con
  él la imagen queda medio píxel más exacta, también con `IMAGE`.
- **Otro CRS**: los píxeles no se deforman (no hay GDAL), pero una imagen
  raster tiene vectores de píxel u / v independientes. Por eso recibe la
  **transformación afín** (6 parámetros, `ocs_geo::georef::Affine`) que
  mejor aproxima la reproyección sobre su extensión. **Se mide el error** en
  puntos distintos de los ajustados y, si supera **medio píxel**, se rechaza
  (salvo `FORCE`) y se indica cuánto. Para rasters muy grandes en otro
  sistema se recomienda reproyectarlos antes (`gdalwarp`).
- **Por qué afín y no solo girar y escalar**: Web Mercator (EPSG:3857) no
  es conforme sobre el elipsoide; a 19°N su escala norte-sur y este-oeste
  difieren ~0,6 %. Con la ortofoto de prueba (1024×768 px, 0,6 m) una
  similaridad fallaba en **1,04 m** y se rechazaba; con la transformación
  afín el error es de **3 mm**.
- Capa `GIS-RASTER`. Formatos de imagen: los de `IMAGE` (PNG, JPEG, TIFF,
  BMP, WebP, GIF).

## 2. Modelo de datos: separados de las entidades CAD

| | Dónde vive | Por qué |
|---|---|---|
| Geometría | Entidades CAD normales: `POINT`, `LWPOLYLINE` (Z constante) o `POLYLINE` 3D (Z variable); un polígono son sus anillos cerrados | Todas las herramientas CAD (forzado, edición, impresión) funcionan con ellas |
| Atributos | XDATA de la aplicación **`OCS_GIS`**: dataset, número de elemento y pares campo/valor tipados | Separados de las propiedades CAD, se guardan en DWG/DXF y AutoCAD los conserva |
| Capa | Una por dataset: `GIS-<nombre>` (o `LAYER`) | Visibilidad y orden por dataset |

Disposición XDATA: `1000 dataset`, `1071 n.º`, y por campo `1000 nombre` +
valor (`1000` texto, `1071` entero, `1040` real, `1070` lógico, `1000` vacío
para nulo). Límite DXF: 255 bytes por texto (se recorta).

### CRS al importar

| Dibujo | Datos | Resultado |
|---|---|---|
| Con CRS | Con CRS distinto | **Reproyección exacta** de cada vértice al CRS del dibujo |
| Con CRS | Sin CRS, dentro del área de uso del CRS del dibujo | Se toman en el CRS del dibujo (se avisa; `CRS <id>` lo indica) |
| Con o sin CRS | Sin CRS, fuera de esa área | Se **adivina** el CRS por las coordenadas (ver `crs_manager.md` §3.1, con la ubicación del dibujo u otro dibujo abierto como referencia); se informa del elegido y de otras posibilidades, y `CRS <id>` fuerza otro |
| Sin CRS | Proyectados (declarados o adivinados) | El dibujo **adopta** el CRS de los datos (se avisa) |
| Sin CRS | Geográficos | El dibujo adopta la **zona UTM** del centro de los datos |

Las entidades existentes **no se tocan**. Cada importación es un paso de
deshacer (la adopción de CRS es otro, como cualquier `GEOCRS`).

## 3. Exportación geográfica — `GEOEXPORT <archivo.geojson> [SELECTED]`

GeoJSON RFC 7946 en WGS 84, del espacio modelo o de la selección.
`POINT` → Point, `LINE` / polilínea abierta / `ARC` → LineString, polilínea
cerrada / `CIRCLE` → Polygon. Los arcos y los bulges se densifican. Propiedades:
`layer` más los atributos `OCS_GIS`, con los nombres exactos de cada origen
(`NOMBRE` y `nombre` son campos distintos). Precisión 1e-9° (≈ 0,1 mm). La
retícula de `GEOGRID` no se exporta. Los demás tipos de objeto se cuentan
como omitidos.

## 4. Consulta y medición

| Comando | Informa |
|---|---|
| `GEOINFO` | Puntos designados: lon/lat decimal y sexagesimal y zona UTM (`GEOINFO x,y` y `GEOINFO CENTER` siguen disponibles) |
| `GEODIST` | Distancia de **cuadrícula**, **factor de escala** (y ppm), distancia sobre el **elipsoide** y **acimut geodésico** |
| `GEOAREA` | Área y perímetro de **cuadrícula** y sobre el **elipsoide** (m² y ha) |
| Barra de estado | Junto al CRS, la latitud/longitud del cursor (1e-6° ≈ 0,1 m) |

Las mediciones CAD (`DIST`, `AREA`) dan valores de cuadrícula. En UTM, la
diferencia con el terreno es el factor de escala: en Boca del Río
(E = 800 000, a 300 km del meridiano central) es **1,00072**, es decir
**72 cm por km** y 0,14 % de área. Este es el valor que comprueban los
tests.

## 5. Retícula — `GEOGRID [UTM | LL] [intervalo]`, `GEOGRID ERASE`

- **UTM**: líneas E/N en el CRS del dibujo, o en su zona UTM si el dibujo
  está en geográficas. Etiquetas `800200 E`, `2117400 N`.
- **LL**: retícula geográfica (meridianos y paralelos, curvos en
  proyección, densificados). Intervalo en grados, minutos `1'` o segundos
  `30"`, y etiquetas `96°08'30"W`.
- Intervalo automático (1–2–5 × 10ⁿ, o grados, minutos y segundos
  redondos). Son objetos del dibujo en la capa `GEO-GRID` (gris), así que
  **se imprimen**. Se marcan con XDATA `OCS_GEOGRID`: volver a ejecutar
  `GEOGRID` la sustituye y `ERASE` la quita, en un paso de deshacer.

## 6. Evaluación de GDAL

| Criterio | GDAL (crate `gdal`) | Solución adoptada |
|---|---|---|
| Compilación | Requiere GDAL C/C++ instalado (o compilarlo: PROJ, SQLite, GEOS…) | Rust puro; `cargo build` sin pasos previos |
| Web (wasm32) | No compila | GeoJSON, CSV, SHP y raster funcionan también en web; GeoPackage, solo en escritorio |
| Distribución | DLL y datos de GDAL/PROJ con el instalador | Nada nuevo |
| Licencia | MIT/X (GDAL); el *binding* `gdal` es MIT | Sin cambios (GPL-3.0 del proyecto) |
| Formatos | Más de 200 | Los que pide el proyecto (GeoJSON, SHP, GPKG, CSV, GeoTIFF y archivos de mundo) |
| Reproyección raster con deformación (*warp*) | Sí | **No**: similaridad con el error medido y rechazo por encima de medio píxel |

**Decisión**: no incorporar GDAL ahora. Si más adelante hacen falta formatos
como KML, DXF GIS o FileGDB, o deformar rasters, GDAL puede añadirse como
función opcional de compilación (`--features gdal`) detrás del mismo
`Dataset`, sin cambiar el resto.

## 7. Pruebas

| Prueba | Dónde |
|---|---|
| GeoJSON: esquema y orden de campos, tipos, nulos, huecos, Z, `crs` antiguo, ida y vuelta, errores | `ocs_geo::gis::geojson` |
| CSV: `;` y coma decimal, comillas, BOM, lon/lat → WGS 84, columnas indicadas | `ocs_geo::gis::csv` |
| WKB: XDR del estándar, EWKB con SRID y Z, ida y vuelta de todos los tipos, blob GeoPackage | `ocs_geo::gis::wkb` |
| SHP: PolyLineZ con atributos Latin-1, anillos y huecos, puntos, archivos truncados | `ocs_geo::gis::shp` |
| WKT: autoridades, nombres ESRI/EPSG/ETRS89, WKT 2, parámetros → PROJ equivalente al catálogo (UTM, LCC, pies) | `ocs_geo::gis::prj` |
| Vincenty (Flinders Peak–Buninyong, 54 972,271 m) y área elipsoidal frente a la fórmula cerrada | `ocs_geo::geodesy` |
| GeoPackage real (SQLite) y Shapefile con `.DBF` en mayúsculas | `app::geo_files` |
| GeoKeys: CRS, PixelIsArea frente a PixelIsPoint, `.prj` junto a JPG | `io::georef` |
| Importación: adopción de UTM, reproyección, atributos, capa, **deshacer** | `app::geo_gis` |
| CSV en el CRS del dibujo y `GEOATTR` | `app::geo_gis` |
| Exportación: ida y vuelta de geometría y atributos, bulge → arco, sin CRS | `app::geo_gis` |
| `GEODIST` (factor 1,00072, convergencia 0°56'), `GEOAREA` (k²), arranque interactivo | `app::geo_tools` |
| Retícula UTM y geográfica, sustitución, `ERASE` y deshacer; lon/lat en la barra de estado | `app::geo_tools` |
| `GEOIMAGE` de 15N a 14N (esquina con error < 1 cm, giro de convergencia) y sin georreferencia | `app::geo_tools` |
| Afín por mínimos cuadrados; Web Mercator → UTM: similaridad > 0,5 m, afín < 1 cm | `ocs_geo::georef` |
| Texto Latin-1 de un Shapefile a través de importación y exportación; la retícula no se exporta | `app::geo_gis` |
| Línea de comandos: los comandos GEO reciben su línea entera (sin diálogo ni retícula previos) | `app::geo_tools` |
| `GEOMAP OFF` retira las teselas en el siguiente tic y el tic se detiene | `app::geo_map_engine` |

### Prueba real (aplicación)

Datos en `C:\dev\OpenCadGis\gis_test`: GeoJSON en WGS 84, Shapefile UTM 14N
con `.prj` ESRI y texto Latin-1 («Calle Ñandú»), CSV con `;` y coma decimal,
y un mosaico de **ortofoto real** (World Imagery, 1024×768 px) en Web
Mercator con `.pgw` y `.prj`, sobre `boca_georef.dwg` (EPSG:32614).

| Paso | Resultado |
|---|---|
| `GEOIMAGE` ortofoto 3857 | Movida a 32614, error **3 mm**, píxel 0,5648 m (= 0,597 · cos 19,13°); continúa **sin salto** en el mapa base a través del borde de la imagen |
| `GEOIMPORT` GeoJSON / SHP / CSV | Reproyectado de 4326; SHP ya en 32614; CSV tomado en el CRS del dibujo |
| `GEOGRID UTM 100` | 12 líneas con etiquetas `800500 E`…, `2117600 N`… |
| `GEODIST` (puntos designados) | 219,3171 m de cuadrícula, k = 1,00071846 (+718,5 ppm), 219,1597 m sobre el elipsoide, acimut 44°05'23" |
| `GEOAREA` (100 × 100 m) | 10 000,00 m² de cuadrícula y 9 985,65 m² sobre el elipsoide |
| `GEOINFO` (punto designado) | −96,14000000 / 19,13000000, zona 14N |
| `GEOEXPORT` | «Pila 1» vuelve a −96,141 / 19,1296 exactos; el CSV conserva su cota; la «Ñ» se conserva |

Capturas: `C:\dev\OpenCadGis\fase6_orto_sin_mapa.png`,
`fase6_orto_con_mapa.png`, `fase6_gis_orto.png`.

### Correcciones de fases anteriores encontradas en la prueba

- **Comandos GEO con argumentos en la línea de comandos**: el gestor de la
  línea de comandos (`command_driver/utilities.rs`) prueba primero el verbo
  solo, salvo una lista de comandos que reciben los argumentos en la misma
  línea. Los GEO no estaban en esa lista, así que `GEOCRS ?` abría antes el
  diálogo (el `waiting_input` de la Fase 5) y `GEOGRID UTM 100` dibujaba
  antes una retícula automática. Se añadieron con
  `geo_tools::takes_inline_arguments`.
- **`GEOMAP OFF` dejaba las teselas en pantalla** hasta el siguiente
  redibujado: el temporizador del mapa se paraba antes de retirarlas. Ahora
  sigue activo mientras queden teselas publicadas (Fase 3,
  `geo_map_wants_tick`).

## 8. Limitaciones

- Sin deformación de rasters (§6). Sin escritura de Shapefile ni
  GeoPackage: se exporta solo a GeoJSON.
- La importación no simplifica geometrías ni crea sombreados para los
  polígonos: sus anillos son polilíneas cerradas.
- Los atributos se consultan con `GEOATTR`; la integración en la paleta de
  propiedades y en la tabla de atributos llega con la interfaz (Fase 7).
- La retícula se ajusta a la extensión del dibujo, no a la vista ni a un
  marco de presentación.
