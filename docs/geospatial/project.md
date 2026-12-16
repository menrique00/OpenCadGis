# Proyecto geoespacial y georreferenciación (Fase 5)

Cada dibujo guarda su configuración geoespacial **en su propio archivo** y
la recupera al abrirse. Hay herramientas para georreferenciar dibujos que
no están en coordenadas reales.

## 1. Qué se guarda

`src/app/geo_project.rs` — `GeoProject`, en un XRECORD con clave
**`OCS_GEOSPATIAL`** bajo el diccionario raíz del dibujo:

| Requisito | Campo | Código |
|---|---|---|
| CRS nativo | id, nombre y, si es personalizado, su definición PROJ (el CRS viaja con el dibujo) | 300 / 301 / 302 |
| CRS de visualización | id | 303 |
| Coordenadas de referencia | longitud, latitud del centro del dibujo | 10 |
| Extensión geográfica | longitud / latitud mínima y máxima | 11 / 12 |
| Proveedor cartográfico | id | 304 |
| Capas activas / visualización | mapa visible, CRS retirado a propósito | 70 (indicadores) |
| Transparencia | opacidad del mapa (0–1) | 40 |

- **El documento es la única fuente de verdad.** `GEOCRS` y `GEOMAP` leen y
  escriben el registro. Cada cambio es un paso de **deshacer**, marca el
  dibujo como modificado y se guarda con él. La referencia y la extensión se
  recalculan en cada cambio.
- **Recuperación al abrir**: al abrir el archivo, el CRS, el mapa y la
  visualización vuelven sin hacer nada más.

### Compatibilidad con AutoCAD / Civil 3D (GEODATA)

- El objeto **GEODATA** de AutoCAD se **lee**: un dibujo de AutoCAD o Civil 3D
  con ubicación geográfica (p. ej. `UTM84-14N`) aparece con su CRS.
- El registro propio tiene prioridad sobre GEODATA. «Quitar CRS» queda
  registrado para que GEODATA no lo devuelva.
- **GEODATA no se escribe**, y esto se aparta de lo previsto en la
  auditoría. AutoCAD localiza GEODATA desde el diccionario de extensión
  del espacio modelo (`ACAD_GEOGRAPHICDATA`), y la biblioteca DWG del
  proyecto (`acadrust`) no admite diccionarios de extensión en los registros
  de bloque, así que un GEODATA nuevo quedaría sin enlazar. Escribirlo así
  podría dar problemas en AutoCAD. El XRECORD es el mecanismo estándar para
  datos de aplicación y AutoCAD lo conserva. Mejora propuesta para
  `acadrust`: diccionario de extensión en `BlockRecord`.

### Formatos sin el registro — archivo auxiliar

DWG y DXF llevan el registro. Al guardar en otro formato (IFCCAD) se escribe
**`<archivo>.ocsgeo.json`** al lado, y al abrir ese formato se recupera de él,
sin ser una edición ni ocupar un paso de deshacer. Una configuración vacía
borra el archivo auxiliar.

## 2. Asignar un CRS o transformar las entidades

| | Comando | ¿Cambia coordenadas? |
|---|---|---|
| **Asignar** CRS: «estas coordenadas ya están en EPSG:32614» | `GEOCRS <crs>` | **No**, solo metadatos |
| **Transformar** al CRS: «pasa el dibujo a EPSG:32615» | `GEOREF TRANSFORM <crs>` | **Sí**, todas las entidades |

Los mensajes de la línea de comandos lo recuerdan en cada caso.

## 3. Herramientas de georreferenciación

`src/app/geo_georef.rs` y `ocs_geo::georef`. Mueven **todo el espacio
modelo** (salvo capas bloqueadas, como cualquier edición) en **un solo paso
de deshacer**, con `transform_entities` del CAD (girar, escalar, trasladar).

| Requisito | Comando |
|---|---|
| Establecer un punto de referencia / asignar coordenadas a un dibujo | `GEOREF POINT x,y E,N` — el punto (x, y) del dibujo pasa a (E, N) del CRS nativo |
| | `GEOREF POINT x,y LL lon,lat` — igual con destino en WGS 84 |
| Georreferenciar por dos puntos de control; traslación y rotación | `GEOREF 2P x1,y1 E1,N1 x2,y2 E2,N2` — traslación + rotación + escala (p. ej. un dibujo en mm) |
| | `… RIGID` — escala fija 1; informa del error en los puntos de control |
| Transformar físicamente a otro CRS | `GEOREF TRANSFORM <crs> [FORCE]` |
| Consultar coordenadas geográficas | `GEOINFO [x,y \| CENTER]` — longitud/latitud (decimal y sexagesimal) y zona UTM; sin argumento, de los puntos que se designen (desde la Fase 6; ver [gis.md](gis.md)) |

### `GEOREF TRANSFORM`: honesto con el error

Un cambio de CRS no es un movimiento rígido. La herramienta ajusta la
similaridad (giro + escala + traslación) que mejor aproxima la
reprojección **en la extensión del dibujo**, **mide** el error en puntos
distintos de los ajustados y:

- lo aplica si el error es ≤ **1 cm**: obras y parcelas;
- **se niega** si es mayor, salvo `FORCE`, e indica el error.

| Caso medido | Error |
|---|---|
| Obra de 1 km, UTM 14N → 15N | < 5 mm, giro ≈ 2° (convergencia de cuadrícula) |
| 100 km, UTM 14N → 15N | > 1 m: rechazado |

## 4. Pruebas

| Prueba | Dónde |
|---|---|
| Registro: escribir, leer, reemplazar sin duplicar, borrar | `app::geo_project` |
| **Ida y vuelta por los escritores y lectores reales DWG y DXF** | `app::geo_project` |
| CRS personalizado reconstruido desde el dibujo | `app::geo_project` |
| **Abrir un DXF guardado en la aplicación** recupera CRS (personalizado), visualización y mapa | `app::geo_project` |
| Archivo auxiliar: escritura, lectura, borrado; solo para formatos sin registro; recuperación al abrir | `app::geo_project` |
| Asignar CRS: sin tocar entidades, marca modificado, registro escrito, **deshacer** paso a paso | `app::geo_crs` |
| Similaridad por 2 puntos (libre, mm, rígida), mínimos cuadrados, inversa, reprojección como similaridad (5 mm / > 1 m) | `ocs_geo::georef` |
| `GEOREF POINT` (UTM y lon/lat), deshacer; `2P` con giro de 90° y escala 0,001; `TRANSFORM` 14N → 15N (< 1 cm) y rechazo de 300 km; `GEOINFO` | `app::geo_georef` |

### Prueba real (aplicación)

1. Abrir un DXF, `GEOCRS EPSG:32614`, `GEOMAP AERIAL`, `GEOZOOM -96.14 19.13 600`,
   **guardar como DWG** y cerrar la aplicación.
2. **Reabrir el DWG sin ejecutar ningún comando**: el mapa World Imagery
   aparece solo, en su sitio. `GEOCRS ?` → EPSG:32614; `GEOMAP ?` → World
   Imagery visible; `GEOINFO` en el centro → −96,14000° / 19,13000°, zona 14N.

## 5. Limitaciones

- GEODATA no se escribe (ver §1); un dibujo de OpenCADStudio abierto en
  AutoCAD no mostrará ubicación geográfica en AutoCAD.
- `GEOREF` toma los puntos escritos (x,y); designarlos con el ratón y una
  interfaz gráfica corresponden a la Fase 7.
- Las herramientas mueven todo el espacio modelo; no hay selección parcial.
- La opacidad del mapa se guarda, pero todavía no se aplica al dibujarlo
  (control de transparencia en la Fase 7).
- IFCCAD es un formato alfa del proyecto; el archivo auxiliar se ha probado
  con la lógica de guardado y apertura, no con un guardado IFCCAD completo
  desde la interfaz.
