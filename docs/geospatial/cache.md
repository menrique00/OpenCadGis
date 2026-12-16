# Gestión de teselas y caché (Fase 4)

Dos niveles de caché, descarga inteligente y modo sin conexión para el mapa
de fondo.

```
vista ─► motor de mapas ─► memoria (LRU, 384 teselas por dibujo)
                              │ falta
                              ▼
                  hilo de trabajo: ocs_geo::cache::decide
                    ├─ disco (SQLite) vigente ............ usar, sin red
                    ├─ disco caducado + en línea ......... descargar (si falla y el
                    │                                       servicio lo permite: copia antigua)
                    ├─ nada + en línea ................... descargar → guardar → decodificar
                    └─ sin conexión ...................... disco si está permitido; si no, nada
```

## 1. Caché en memoria

- Por dibujo y capa (proveedor + CRS): hasta **384** teselas ya
  decodificadas y reproyectadas, con desalojo LRU que nunca expulsa una
  tesela de la vista actual (`app::geo_map_engine`).
- Las texturas GPU de las teselas visibles se reutilizan entre fotogramas
  (Fase 3).

## 2. Caché en disco (SQLite)

`crates/ocs_io/src/io/tile_cache.rs`, solo en escritorio (`rusqlite` con SQLite incluido).
La web mantiene solo la caché en memoria.

Archivo: `<config>/OpenCADStudio/geo_tile_cache.sqlite` (en Windows,
`%APPDATA%\OpenCADStudio\`). Modo WAL.

| Tabla `tiles` | |
|---|---|
| `provider` | identificador del proveedor **y** URL del servicio (`esri.world_imagery\|https://…`): un proveedor personalizado que cambia de servidor nunca muestra teselas del anterior |
| `z`, `x`, `y` | nivel, columna, fila |
| `format` | `jpeg`, `png`, `webp` |
| `image` | bytes tal como se descargaron |
| `fetched_at` | fecha de descarga (Unix) |
| `expires_at` | caducidad (Unix) |
| `last_used`, `bytes` | para el desalojo |

La tabla `services` guarda la descripción `?f=json` de cada servicio, para
que el mapa pueda arrancar sin conexión.

### Políticas (`ocs_geo::cache`)

| Política | Regla |
|---|---|
| Caducidad | `Cache-Control` de cada respuesta: `max-age` / `s-maxage`; `no-cache` = 0; `no-store` = no se guarda. Sin cabecera: 24 h. ESRI envía `max-age=86400` (24 h) |
| Límite de almacenamiento | 512 MB por defecto (`GEOCACHE LIMIT`). Al superarlo se borran primero las caducadas y luego las de uso más antiguo |
| Qué no se guarda | teselas de relleno («Map data not yet available»), respuestas que no son imagen, `no-store` |

## 3. Descarga inteligente

| Requisito | Implementación |
|---|---|
| Descarga asíncrona | Un hilo de trabajo por tesela (disco + red + decodificación + malla); la interfaz nunca espera |
| Control de concurrencia | Máximo **6** peticiones simultáneas por dibujo |
| Prioridad de teselas visibles | Las de la vista, del centro hacia fuera; la precarga solo cuando la vista está completa |
| Precarga de teselas próximas | Anillo de una tesela alrededor de la vista (máx. 32), al mismo nivel; se guarda en caché pero no se dibuja |
| Cancelación de solicitudes innecesarias | Solo se inician peticiones de la vista actual; al moverse, las pendientes de la vista anterior no se inician; una tesela de otra capa que llega tarde se descarta |
| Reutilización de teselas almacenadas | Memoria → disco → red, en ese orden |

## 4. Modo sin conexión

`GEOCACHE OFFLINE ON|OFF` (se guarda en `geo_cache.json`).

- No se hace **ninguna** petición de red: ni teselas ni descripciones de
  servicio (se usa la guardada).
- **Condiciones de uso**: una tesela dentro de su vigencia
  (`Cache-Control`) se muestra siempre. Mostrarla **pasada** su vigencia sin
  conexión es uso sin conexión, y los mapas base de ESRI lo prohíben
  (`exportTilesAllowed: false`). Para ellos, el modo sin conexión muestra solo
  teselas vigentes. Los servicios que no lo prohíben (XYZ propios, MapServer
  con `exportTilesAllowed: true`) muestran también las caducadas.
- En línea, si una descarga falla y el servicio lo permite, se muestra la
  copia caducada.
- Al volver a estar en línea, las teselas que no se pudieron mostrar se
  piden de nuevo.
- **No hay descarga masiva de zonas** para uso sin conexión, porque ESRI no
  la permite. Si en el futuro se añade, debe limitarse a servicios con
  `exportTilesAllowed: true`.

## 5. Administración — `GEOCACHE`

| Entrada | Efecto |
|---|---|
| `GEOCACHE` / `GEOCACHE ?` | Teselas, MB usados / límite, caducadas, desglose por proveedor, archivo, teselas de esta sesión (caché / descargadas), modo sin conexión |
| `GEOCACHE CLEAR [ALL \| <proveedor>]` | Borra teselas (todas o de un proveedor) y compacta el archivo; vacía también la memoria |
| `GEOCACHE PURGE` | Borra las caducadas |
| `GEOCACHE LIMIT <MB>` | Límite de disco (desaloja al momento si hace falta) |
| `GEOCACHE OFFLINE [ON \| OFF]` | Modo sin conexión (sin argumento, alterna) |

La sección «Caché» de la interfaz gráfica es la Fase 7.

## 6. Pruebas

| Prueba | Dónde |
|---|---|
| Caducidad desde `Cache-Control` (incluida la respuesta real de ESRI), decisiones en línea y sin conexión según las condiciones del servicio, orden de desalojo | `ocs_geo::cache` |
| SQLite: guardar/leer, persistencia al reabrir, clave por proveedor, descripciones de servicio, estadísticas, borrar, purgar, límite (caducadas primero, luego LRU) | `io::tile_cache` |
| Precarga del anillo cuando la vista está completa (y no se dibuja), modo sin conexión sin errores y reintento al volver en línea | `app::geo_map_engine` |
| `GEOCACHE`: modo sin conexión, límite, informe, errores | `app::geo_cache` |

### Prueba real (aplicación, red, disco)

Tres sesiones independientes de la aplicación con la misma vista (Boca del
Río, EPSG:32614, World Imagery, 600 m):

| Sesión | Desde caché | Descargadas | Caché en disco |
|---|---|---|---|
| 1, en línea | — | (todas) | 82 teselas, 0,9 MB |
| 2, en línea, tras reiniciar | **82** | **0** | 82 teselas |
| 3, **sin conexión**, tras reiniciar | **82** | **0** | 82 teselas, 0 caducadas |

En la sesión 3 el mapa se mostró completo sin ninguna petición de red, con la
descripción del servicio leída de la caché.

### Comportamiento medido en la Fase 8

En el recorrido de 30 km de ida y vuelta de la validación del motor (ver
[map_engine.md](map_engine.md)), la caché de memoria (384 teselas, LRU)
desaloja las teselas lejanas a la ida. A la vuelta se piden de nuevo 861
teselas, que en la aplicación salen del **disco**: con la caché en disco
llena, el recorrido completo se hace **sin red**. Una vista reciente se
sirve desde memoria sin ninguna petición.

## 7. Dependencias

| Crate | Licencia | Plataforma | Motivo |
|---|---|---|---|
| `rusqlite` 0.41 (`bundled`, sin *features* por defecto) | MIT | solo escritorio | SQLite pedido por la especificación; incluido en el binario, sin biblioteca del sistema |

Transitivas nuevas: `libsqlite3-sys` (MIT; compila SQLite, de dominio
público), `fallible-iterator`, `fallible-streaming-iterator`, `vcpkg`
(auxiliar de compilación). El compilador de C ya era necesario (`meshopt`).

## 8. Limitaciones

- Web: sin caché en disco (IndexedDB queda como mejora futura) y por tanto
  sin modo sin conexión real.
- El límite de disco se comprueba cada 64 escrituras, no en cada una.
- El límite de nivel por falta de datos (Fase 3) no se guarda en disco: tras
  reiniciar se vuelve a descubrir.
- No se usan `ETag` / `If-None-Match` para revalidar teselas caducadas: se
  descargan de nuevo.
