# Guía de uso — Funciones geoespaciales

Esta guía explica cómo trabajar en OpenCADStudio con coordenadas reales,
mapas de fondo y datos SIG. Todo está en la pestaña **Geospatial** de la
cinta, y cada botón ejecuta un comando que también se puede escribir en la
línea de comandos (se indica entre paréntesis).

> **Las coordenadas de su dibujo no cambian** al asignar un sistema de
> coordenadas, mostrar un mapa o cambiar de mapa. Solo *Georreferenciar* y
> *Transformar dibujo* mueven las entidades, y siempre se pueden deshacer.

## 1. Primeros pasos: un dibujo con mapa

1. Abra o cree el dibujo. Si sus coordenadas son UTM (por ejemplo,
   E 800 878, N 2 117 674 en Veracruz), están en la zona UTM de la obra.
2. **Coordinate System → Sistema de coordenadas** (`GEOCRS`): busque su
   sistema por nombre o código (`32614`, «UTM 14N», «Web Mercator»…) y pulse
   *Asignar al dibujo*. Con *Detectar UTM* se propone la zona a partir de una
   longitud/latitud. También puede escribir `GEOCRS 32614`.
3. **Map → Mapa sí/no** (`GEOMAP TOGGLE`): aparece el mapa por defecto,
   **CARTO Voyager**, debajo del dibujo.
4. Para cambiar de mapa, use el desplegable **Tipo de mapa**:

   | Opción | Comando | Mapa |
   |---|---|---|
   | Carto Voyager | `GEOMAP carto.voyager` | Calles, estilo claro (por defecto) |
   | Ortofoto | `GEOMAP AERIAL` | Imagen de satélite (ESRI World Imagery) |
   | Calles | `GEOMAP ROAD` | ESRI World Street Map |
   | Esri Topo | `GEOMAP esri.world_topo_map` | Mapa topográfico de ESRI |
   | Sombreado | `GEOMAP HILLSHADE` | Relieve sombreado |

La configuración (CRS, mapa, opacidad) **se guarda con el dibujo** (DWG y
DXF) y se recupera al abrirlo.

## 2. Ver y ajustar el mapa

- **Zoom y desplazamiento**: los de siempre. El mapa se carga solo, del
  centro hacia fuera; mientras llegan las teselas finas se ve una versión
  más gruesa. La interfaz nunca espera a la red.
- **Transparencia**: **Map → Transparencia** abre la pestaña *Capas* del
  diálogo *Geoespacial*. Mueva el deslizador de *Opacidad* y suéltelo; o
  escriba `GEOMAP OPACITY 50` / `GEOMAP TRANSPARENCY 50`.
- **Actualizar mapa** (`GEOMAP REFRESH`): vuelve a cargar las teselas.
- **Proveedores de mapa** (`GEOMAP`): lista de servicios con su estado,
  detalles técnicos y atribución, tesela de prueba y **servicios propios**
  (ArcGIS MapServer o plantilla XYZ `…/{z}/{x}/{y}.png`).
- La **atribución** del servicio aparece sobre el mapa mientras está
  visible. Es obligatoria según las condiciones de uso de cada servicio.

### Clave de acceso de un servicio

La clave de **CARTO viene incluida en el programa**: no hay que configurar
nada. Para usar otra clave, o la de otro servicio XYZ, guárdela en
`%APPDATA%\OpenCADStudio\geo_map_keys.json` (Windows), que tiene prioridad:

```json
{ "carto.voyager": "su_clave" }
```

La clave se envía con cada petición de tesela. **No se guarda en el
dibujo**, así que puede compartir sus archivos sin compartir la clave.
Reinicie la aplicación después de cambiar el archivo. Los detalles están en
[providers.md](providers.md).

## 3. Sistemas de coordenadas

En el diálogo **Sistema de coordenadas** (`GEOCRS`):

| Campo | Para qué sirve |
|---|---|
| CRS del dibujo | El sistema en el que están las coordenadas de sus entidades |
| CRS del mapa | El sistema en el que se *muestra* el mapa (normalmente el mismo) |
| Búsqueda / EPSG | Busca por nombre, alias o código EPSG |
| Detectar UTM | Propone la zona UTM de una longitud/latitud (con las excepciones de Noruega y Svalbard) |
| Transformación de prueba | Convierte un punto entre dos sistemas sin tocar el dibujo |
| CRS personalizado | Añade un sistema propio con su definición PROJ |
| **Transformar dibujo** | Mueve **todo el dibujo** al sistema seleccionado (`GEOREF TRANSFORM`). Solo si el cambio es un movimiento rígido; si no, se rechaza y se explica el motivo |

`GEOCRS ?` informa del sistema actual en la línea de comandos.

## 4. Capas, raster y orden de dibujo

**Layers → Capas geo** (`GEOLAYERS`):

- **Mapa de fondo**: visible sí/no, opacidad. Siempre queda detrás de todo.
- **Imágenes raster** (ortofotos insertadas): visible sí/no, atenuación
  (*fade*), **Delante / Detrás** respecto al resto del dibujo.
- **Capas SIG** (datos importados y retículas): activada sí/no y
  transparencia de la capa.

Los cambios de capas e imágenes se pueden deshacer (`Ctrl+Z`).

## 5. Ir a un lugar y consultar coordenadas

**Geolocation → Ir a ubicación** (`GEOLOCATE`):

- **Longitud / latitud** (WGS 84) → *Centrar mapa*.
- **Coordenadas UTM** (este, norte y zona, p. ej. `14N`) → *Centrar mapa*.
  Vale cualquier zona, no solo la del dibujo.
- *Tamaño de vista* fija el ancho visible en metros.
- Directamente: `GEOLOCATE -96.14 19.13 500`.

**Coordenadas del cursor**: la barra de estado muestra siempre la latitud y
longitud del cursor. **Coordenadas de punto** (`GEOINFO`) da las coordenadas
geográficas y UTM de los puntos que designe, y **Detectar UTM**
(`GEOINFO CENTER`) da la zona del centro de la vista.

## 6. Datos SIG

| Botón | Comando | Qué hace |
|---|---|---|
| Importar datos SIG | `GEOIMPORT` | GeoJSON, Shapefile, GeoPackage o CSV → entidades CAD reproyectadas al CRS del dibujo, una capa por conjunto, atributos conservados |
| Imagen georreferenciada | `GEOIMAGE` | Inserta un GeoTIFF o una imagen con *world file* en su sitio |
| Exportar GeoJSON | `GEOEXPORT` | Exporta el espacio modelo (o la selección, `SELECTED`) a GeoJSON en WGS 84 |
| Atributos SIG | `GEOATTR` | Muestra los atributos de los objetos seleccionados |
| Retícula / Quitar retícula | `GEOGRID` / `GEOGRID ERASE` | Retícula UTM o de latitud/longitud con rótulos, que se imprime |
| Distancia / Área geodésica | `GEODIST` / `GEOAREA` | Distancia, acimut y área sobre la cuadrícula y sobre el elipsoide |

Desde la cinta, Importar, Imagen y Exportar abren el selector de archivos.
Escritos con una ruta (`GEOIMPORT "C:\datos\parcelas.shp"`), funcionan sin
diálogo, como en los scripts.

## 7. Caché y trabajo sin conexión

**Cache → Caché de teselas** (`GEOCACHE`) muestra el espacio usado, las
teselas guardadas y caducadas, el límite y los aciertos de la sesión.

- **Modo sin conexión** (`GEOCACHE OFFLINE`): no se descarga nada y se usa lo
  guardado. Los mapas de ESRI, por sus condiciones, solo se muestran sin
  conexión mientras las teselas guardadas no han caducado.
- **Límite** (MB), **Quitar caducadas**, **Vaciar caché**.
- Las zonas ya visitadas se vuelven a ver al instante, incluso tras
  reiniciar.

## 8. Georreferenciar un dibujo en coordenadas locales

Si el dibujo está en coordenadas locales (0,0 en una esquina de la obra):

- `GEOREF POINT`: un punto del dibujo y sus coordenadas reales → traslación.
- `GEOREF 2P`: dos puntos → traslación, giro y escala.

Estas órdenes **sí mueven** las entidades (es su objetivo), en un solo paso
que se puede deshacer.

## 9. Problemas frecuentes

| Síntoma | Causa y solución |
|---|---|
| «El dibujo no tiene sistema de coordenadas» | Asigne uno con `GEOCRS` |
| El mapa sale en otro sitio | El CRS asignado no es el de las coordenadas del dibujo (p. ej. zona UTM equivocada). Compruebe con `GEOINFO` un punto conocido |
| Teselas grises con mucho zoom | El servicio no tiene imagen tan detallada en esa zona; se amplía el último nivel disponible |
| No se ve nada sin conexión | Esa zona no se visitó antes, o sus teselas de ESRI caducaron |
| Error 499 «Token Required» | El servicio propio exige un token de ArcGIS, que todavía no se admite |
| El mapa no sale al imprimir | Limitación actual: el mapa es solo de pantalla |
