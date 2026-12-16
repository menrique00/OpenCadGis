# Motor de mapas (Fase 3)

Muestra la cartografía del proveedor activo **dentro del viewport CAD**, con
el motor gráfico existente (wgpu a través de iced), por debajo de todas las
entidades y reproyectada al CRS del dibujo.

## 1. Resultado

Dibujo en **EPSG:32614**, **ESRI World Imagery** de fondo, centrado en Boca
del Río, Veracruz, con dos líneas CAD sobre una carretera y un puente. Se
verificó con zoom y desplazamiento (§6).

```text
GEOCRS EPSG:32614
GEOMAP AERIAL
GEOZOOM -96.14 19.13 600
```

## 2. Arquitectura

```
ocs_geo::map                     (sin red, sin GPU, probado aislado)
  plan_view(grid, drawing→grid, vista, píxeles, máx.)  → TilePlan (nivel, teselas)
  tile_mesh(grid, tesela, grid→drawing, tolerancia)    → malla reproyectada

app::geo_map_engine              (una capa por dibujo)
  GeoMapTick (100 ms, solo con mapa activo)
    ├─ CRS del dibujo + proveedor + Scene::models.map_view → plan_view
    ├─ teselas que faltan → app::geo_map_tiles::fetch_then  (hilo de trabajo:
    │                         descarga + decodifica + malla)
    └─ publish → Scene::models.map_tiles (Arc<Vec<ImageModel>>)
  GeoMapTile (llega una tesela) → caché → publish → más peticiones

scene::view::render              (por fotograma)
  build_viewport_for_pane  → escribe Scene::models.map_view (esquinas en z = 0, f64)
  ViewportData.map_tiles   → firma de fotograma + subida GPU
scene::pipeline                  pasada 1: fondo → MAPA → sombreados → …
```

### Orden de dibujo (requisito 3.1)

| Orden | Capa | Dónde |
|---|---|---|
| 1 | Fondo del viewport | `background_pipeline` (pasada 1) |
| 2 | **Mapa** | `map_pipeline` (pasada 1, justo después del fondo) |
| 3 | Imágenes georreferenciadas | pasada 2 (rásteres existentes) |
| 4 | Entidades CAD | pasadas siguientes |
| 5–6 | Selección, previsualización, cursor | pasadas finales / superposiciones |

`map_pipeline` es el pipeline de imágenes **sin prueba ni escritura de
profundidad** (`Always`, `depth_write = false`). El mapa queda debajo de
todo, también en vistas 3D, y nunca oculta ni recorta nada.

## 3. Integración CRS (requisito 3.2)

- El dibujo **no se mueve**: las teselas se reproyectan **al** CRS del dibujo.
  Las coordenadas de las entidades no se tocan (hay una prueba que lo verifica).
- `plan_view` lleva el contorno de la vista (8 muestras por lado) al CRS del
  servicio, porque un rectángulo UTM no es rectangular en Web Mercator. Con
  eso obtiene la resolución y el nivel, limita a 64 teselas (con niveles más
  gruesos si hace falta) y las ordena del centro hacia fuera.
- `tile_mesh` **no trata la tesela como un rectángulo**: genera una malla y
  la subdivide (1, 2, 4… 16 celdas por lado) hasta que la distancia entre la
  malla y la imagen exacta de la tesela es menor que **medio píxel de la
  tesela**. Cada vértice es la transformación exacta de su punto.
- Precisión UTM: los vértices usan el formato doble-simple del proyecto
  (`pos` + `pos_low`) con cámara relativa al ojo, igual que los rásteres.

Dato medido: cerca del meridiano central, Web Mercator→UTM es casi afín. Una
tesela de 156 km (nivel 8) se curva solo ~3,5 m, frente a píxeles de 611 m,
así que basta un cuadrilátero. La subdivisión se activa en niveles de
continente o lejos del meridiano central, donde se usa el máximo de 16×16.

## 4. Control del viewport (requisito 3.3)

| Acción | Cómo |
|---|---|
| Zoom, desplazamiento, ajustar extensión | Los propios del CAD; el motor sigue a la vista |
| Centrar por coordenadas / zoom a extensión geográfica | **`GEOZOOM <lon> <lat> [ancho_m]`** (WGS 84 → CRS del dibujo) |
| Centrar por entidades | `ZOOM` existente (Objeto / Extensión); el mapa sigue a la vista |

## 5. Rendimiento (requisito 3.4)

| Requisito | Implementación |
|---|---|
| Renderizado GPU | Texturas wgpu, pasada del pipeline existente |
| Carga asíncrona | `Task` de iced; descarga + decodificación + malla en un hilo de trabajo; la interfaz nunca espera |
| Descarga concurrente | Hasta **6** peticiones simultáneas por dibujo |
| Control de solicitudes | Solo se piden las teselas de la vista (máx. 64), del centro hacia fuera; las que fallan no se reintentan en bucle |
| Cancelación de solicitudes obsoletas | Las peticiones pendientes son siempre de la vista actual; una tesela que llega para otro proveedor o CRS se descarta |
| Reutilización de texturas | `upload_map_tiles` conserva la textura GPU de cada tesela ya residente (por clave) y solo sube las nuevas |
| Liberación de recursos GPU | Las teselas que dejan de verse se sueltan en la siguiente subida; caché CPU LRU de 384 teselas por dibujo |
| Niveles de detalle | Nivel según la resolución de pantalla; mientras carga el nivel fino, se ven debajo las teselas más gruesas en caché |
| Caché de fotograma | `render_signature` incluye la lista de teselas: una tesela nueva fuerza el redibujado |
| Sin datos (relleno de ESRI) | Detección del relleno «Map data not yet available»; la capa se limita al último nivel con datos y lo amplía (*over-zoom*) |

### Medición de la Fase 8

Pruebas `app::geo_map_engine` (red simulada; descarga, decodificación y
malla reales en el hilo de prueba):

| Comprobación | Resultado |
|---|---|
| **Niveles de zoom**: vistas de 80 m a 320 km sobre Boca del Río | Siempre entre 1 y 64 teselas; el nivel nunca se afina al alejar; ≤ 96 peticiones por vista (vista + anillo de precarga); el punto CAD del centro siempre bajo una tesela |
| **Desplazamiento continuo**: 30 km al este en pasos de 150 m y vuelta (401 pasos) | 2,2 ms por paso (planificar, pedir, recibir, publicar); como máximo 24 teselas dibujadas a la vez; nunca más de 384 decodificadas (≈ 100 MB de CPU); ninguna tesela pedida dos veces a la ida; el mapa siempre bajo el punto CAD del centro |
| **Solicitudes**: 1233 teselas distintas, 2094 peticiones | La vuelta vuelve a pedir las teselas desalojadas de la caché de memoria; en la aplicación esas peticiones las sirve la **caché en disco** sin red (ver [cache.md](cache.md)) |
| **Volver a una vista** reciente | 0 peticiones (memoria) |

**GPU**: solo se suben las teselas visibles, como máximo 64 + 24 de relleno,
de 256 × 256 RGBA (≈ 256 KB cada una): **≤ 23 MB de textura** por viewport.
Las texturas que dejan de verse se liberan en la subida siguiente. El uso
real de la GPU no se puede medir en una prueba automática sin ventana.

## 6. Prueba funcional (requisito 3.5)

Ejecutada en la aplicación real (ventana, GPU AMD con DX12, red real) y
automatizada con la API REST local del propio programa.

1. Dibujo nuevo, `GEOCRS EPSG:32614`, `GEOMAP AERIAL`, `GEOZOOM -96.14 19.13 600`.
2. Captura A (600 m de ancho, 0,74 m/px): imagen continua, atribución visible.
3. Dos **líneas CAD** dibujadas sobre el eje de una carretera y el puente que
   cruza un canal (coordenadas UTM tomadas de la captura A).
4. Captura B, zoom ×6,6 sobre el puente (0,11 m/px): las líneas siguen
   sobre la carretera y el puente.
5. Captura C, desplazamiento de 500 m al este; captura D, vuelta al puente.

| Comprobación | Resultado |
|---|---|
| A (nivel ~17) frente a B (nivel 19), registro de imagen con las líneas enmascaradas | correlación 0,982, desfase **0,25 m / 0,50 m** (por debajo de un píxel de A) |
| B frente a D (tras desplazar y volver) | diferencia media 0,002/255: idénticas, sin deriva, servidas desde caché |
| Punto del mapa en Boca del Río frente a la coordenada UTM del CAD (prueba unitaria) | < 5 cm |

Durante la prueba apareció y se corrigió un problema real: a 0,11 m/px ESRI
no tiene imagen en esta zona (niveles ≥ 20) y responde con su tesela de
relleno gris con HTTP 200. Ahora se detecta y se amplía el nivel 19.

## 7. Pruebas automáticas

| Prueba | Dónde |
|---|---|
| Planificación: nivel de Boca del Río (17/18), centro primero, límite de teselas → niveles gruesos, vistas mundiales y degeneradas | `ocs_geo::map` |
| Malla: mismo CRS = un quad exacto; Web Mercator→UTM dentro de tolerancia en niveles 10–19; subdivisión según curvatura; vértices exactos | `ocs_geo::map` |
| Punto del mapa = coordenada del CAD (< 5 cm) | `ocs_geo::map` |
| Detección del relleno de ESRI frente a vegetación, arena, gris parcial | `ocs_geo::providers` |
| Motor: peticiones del centro, límite de concurrencia, tesela donde el dibujo la tiene (doble-simple), atribución, relleno de huecos al hacer zoom, caché al desplazarse, apagado / sin CRS / cambio de CRS, teselas tardías, errores notificados una vez, límite de nivel por falta de datos | `app::geo_map_engine` |

## 8. Archivos

| Archivo | Cambio |
|---|---|
| `crates/ocs_geo/src/map.rs` | **nuevo**: planificación y mallas |
| `src/app/geo_map_engine.rs` | **nuevo**: motor, `GEOZOOM`, pruebas |
| `crates/ocs_render/src/scene/pipeline/mod.rs` | `map_pipeline`, `gpu_map_tiles`, `upload_map_tiles`, dibujo tras el fondo |
| `crates/ocs_render/src/scene/view/render.rs` | `ViewportData.map_tiles`, subida, firma de fotograma, `Scene::models.map_view` |
| `crates/ocs_render/src/scene/mod.rs` | `Scene::models.map_tiles`, `Scene::models.map_view`, `MapViewSample` |
| `src/app/geo_map_tiles.rs` | `fetch_then` (descarga + proceso en el mismo hilo) |
| `src/app/view/mod.rs` | suscripción `GeoMapTick`, atribución sobre el viewport |
| `src/app/mod.rs`, `update/mod.rs`, `commands/mod.rs`, `geo_map.rs` | mensajes, despacho, acceso al proveedor |
| `locales/*` | `tiles-failed`, `zoom-usage`, `zoomed` |

## 9. Limitaciones

- Solo **espacio modelo** (pestañas de viewport); los viewports de
  presentación (paper space) no muestran el mapa todavía.
- Vistas 3D / perspectiva: el mapa se dibuja en el plano z = 0 y la vista se
  estima con los rayos de las esquinas; en vistas muy inclinadas la
  planificación es aproximada.
- El límite por falta de datos es por capa, no por zona: tras encontrar el
  relleno en una zona, la capa no pide niveles más finos en ninguna otra
  hasta que se reconstruye (cambio de proveedor o CRS).
- La memoria de CPU por dibujo con mapa es fija (hasta 384 teselas, unos
  100 MB); no se adapta a la memoria del equipo.
- El mapa no sale en impresión/PDF.
- La versión web (wasm) no se ha probado en este equipo.
