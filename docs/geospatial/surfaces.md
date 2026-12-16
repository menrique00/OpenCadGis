# Superficies TIN

Superficies trianguladas (TIN) creadas a partir de puntos topográficos, al
estilo de Civil 3D. **La fuente de datos son archivos CSV.**

| Fase | Contenido | Estado |
|---|---|---|
| **S1** | Motor: triangulación, filtros, consultas, curvas de nivel, estadísticas | ✅ este documento |
| **S2** | Importación CSV (con y sin cabecera: PNEZD, PENZD, ENZ…), comando `GEOSURFACE`, guardado en el DWG | ✅ |
| **S3** | Cinta, diálogo *Superficies*, estilos (componentes, suavizado), cota bajo el cursor | ✅ |
| **S4** | Análisis de elevación y pendiente (bandas con áreas), aristas de triángulos | ✅ |
| S5 | Volúmenes y comparación; dibujo en GPU para superficies muy grandes | pendiente |

## 1. Motor (`ocs_geo::surface`, Fase S1)

Está en el crate geoespacial, sin interfaz, red ni GPU, y se prueba por
separado (`cargo test -p ocs_geo surface`).

```text
puntos (x, y, z) ──► Tin::build(points, BuildOptions) ──► (Tin, BuildReport)
                         │ 1. descarta coordenadas no finitas
                         │ 2. une duplicados (tolerancia, política)
                         │ 3. Delaunay (spade, coordenadas relativas al centro)
                         │ 4. quita triángulos: arista máxima, contorno, huecos
                         ▼
Tin ── elevation_at(x, y) · slope_at(x, y) · triangle_slopes()
    ── stats() · edges() · border_edges()
    ── contours(ContourOptions) ──► Vec<Contour>
```

### Opciones de construcción (`BuildOptions`)

| Opción | Por defecto | Equivalente en Civil 3D |
|---|---|---|
| `duplicate_tolerance` | 0,001 (1 mm) | — |
| `duplicates`: `First` / `Last` / `Average` | `Last` | «Usar la cota más reciente» |
| `max_edge_length` | sin límite | «Longitud máxima de triángulo» |
| `boundary` (contorno exterior) | ninguno | Contorno exterior |
| `holes` | ninguno | Contornos de ocultación |

Un triángulo queda fuera de un contorno cuando su **centroide** está fuera
(contorno «no destructivo»: no se recortan triángulos).

`BuildReport` informa de los puntos recibidos, los no válidos, los
duplicados unidos, los triángulos de la triangulación y los quitados por
cada regla.

### Consultas

| Función | Devuelve |
|---|---|
| `elevation_at(x, y)` | Cota por interpolación lineal en el triángulo; `None` fuera de la superficie |
| `slope_at(x, y)` | Pendiente (tanto por uno) y orientación (grados desde el norte de la cuadrícula, sentido horario, hacia abajo) |
| `stats()` | Puntos, triángulos, cota mínima, máxima y media, área en planta y área inclinada, extensión, arista máxima y mínima |
| `edges()`, `border_edges()` | Aristas de los triángulos y aristas del borde (exterior y huecos), para dibujar |

Las consultas usan una rejilla de cajas de los triángulos (unos 2 por
celda), así que su coste no depende del tamaño de la superficie.

### Curvas de nivel (`contours`)

- Cotas `base + k · intervalo`. Una de cada `major_every` es **maestra**
  (curva maestra de Civil 3D = intervalo × `major_every`).
- Cada triángulo se corta con cada plano de cota. Un vértice cuenta como
  «por encima» si `z ≥ cota`, de modo que cada triángulo cortado da
  exactamente un segmento y las curvas no se ramifican.
- Los segmentos se unen por la **arista de la malla** en la que caen (o por
  el vértice, si la cota pasa justo por él). Las piezas de triángulos
  vecinos encajan exactamente, sin tolerancias de distancia.
- Cada curva es abierta (llega al borde) o cerrada (anillo).
- Una cota que solo toca un vértice suelto, por ejemplo la esquina más alta,
  no da línea.

### Coordenadas

- **Los vértices son los puntos de entrada, sin modificar** (prueba bit a
  bit). La triangulación se calcula con coordenadas relativas al centro de
  los puntos, para que las coordenadas UTM grandes no pierdan precisión en
  los predicados geométricos, pero todo lo que devuelve el motor está en las
  coordenadas originales.
- x = este, y = norte, z = cota, en las unidades del dibujo.

### Dependencia

| Crate | Versión | Licencia | Motivo |
|---|---|---|---|
| `spade` | **=2.15.1** | MIT OR Apache-2.0 | Delaunay robusto (predicados exactos), en Rust puro y compatible con wasm. Ya estaba en el árbol a través de `opencadkernel` con la misma versión fijada: **`Cargo.lock` solo añade la arista `ocs_geo → spade`** y no entra ningún crate nuevo. Admite Delaunay con restricciones, para futuras líneas de rotura |

## 2. Pruebas (S1)

Todas en `crates/ocs_geo/src/surface/tests.rs`, con coordenadas UTM reales
(E 800 000, N 2 117 000):

| Prueba | Comprueba |
|---|---|
| Plano | Cota y pendiente exactas en 500 puntos aleatorios (< 1e-9); orientación; nº de triángulos = 2n − h − 2; área en planta e inclinada exactas; extensión |
| Coordenadas | Los vértices son bit a bit los puntos de entrada |
| Fuera de la superficie | `None` fuera, en NaN; valores correctos en el borde y en un vértice |
| Duplicados | `First` / `Last` / `Average` a menos de 1 mm; puntos no válidos contados |
| Degenerados | Menos de 3 puntos distintos, todos alineados |
| Arista máxima | Dos zonas separadas: sin límite se unen; con límite queda el hueco; si se quita todo, error |
| Contorno y huecos | Fuera del contorno y dentro del hueco no hay superficie; bordes |
| Curvas en un plano | Rectas exactas (< 1e-9), una por cota, maestras cada 4 |
| Curvas en un cono | Anillos cerrados de radio = cota; abiertas donde las corta el borde |
| Cotas por vértices y zonas planas | Una sola pieza por cota |
| Rendimiento | 200 000 puntos aleatorios |

**Rendimiento** (`cargo test --release`, este equipo):

| Operación | Tiempo |
|---|---|
| Triangular 200 000 puntos (≈ 400 000 triángulos) | **0,56 s** |
| Curvas de nivel cada 1 m (162 curvas) | **63 ms** |
| 100 000 consultas de cota | **42 ms** (0,4 µs cada una) |

## 3. Archivos de puntos CSV (`ocs_geo::surface::points`, Fase S2)

`read_points(texto, PointFileOptions)` lee los formatos de Civil 3D
(P = número de punto, N = norte, E = este, Z = cota, D = descripción):

| Caso | Cómo se leen las columnas |
|---|---|
| **Con encabezado** | Por nombre y en cualquier orden: `x`/`este`/`easting`/`e`, `y`/`norte`/`northing`/`n`, `z`/`cota`/`elevation`, `p`/`punto`/`id`/`number`, `d`/`desc`/`descripcion`/`codigo` |
| **Sin encabezado**, formato indicado | `PNEZD`, `PENZD`, `PNEZ`, `PENZ`, `NEZ`, `ENZ` (= `XYZ`), `NEZD`, `ENZD` |
| **Sin encabezado**, automático | 3 columnas → ENZ; 4 → PNEZ (ENZD si la 4.ª es texto); 5 o más → PNEZD |

- **Separador** detectado en la primera línea: tabulador, `;` o `|` (si dan
  3 o más columnas), después coma y, si no, espacios. Con `;` o tabulador se
  admite la **coma decimal** (`800878,9`).
- Separado por espacios, una descripción con espacios se conserva entera
  (`BORDE DE CALLE`).
- Las líneas que empiezan por `#` son comentarios. Las filas sin este, norte
  o cota numéricos **se omiten y se informa de su número de línea**.
- `geographic` indica si todos los valores caben en ±180 / ±90, es decir,
  si parecen longitud/latitud.

## 4. Comando `GEOSURFACE` (Fase S2)

| Entrada | Efecto |
|---|---|
| `GEOSURFACE CREATE nombre "archivo.csv" [opciones]` | Lee los puntos, crea la superficie y la dibuja |
| `GEOSURFACE REBUILD nombre [opciones]` | La vuelve a crear desde sus puntos guardados; las opciones pueden cambiar |
| `GEOSURFACE ERASE nombre` | Borra la superficie y su dibujo |
| `GEOSURFACE ?` · `GEOSURFACE ? nombre` | Lista las superficies con puntos, triángulos, cotas, área e intervalo |
| `GEOSURFACE` · `GEOSURFACE NEW` | Abre el diálogo *Superficies* (S3) / su formulario de superficie nueva |

| Opción | Valores | Por defecto |
|---|---|---|
| `FORMAT` | `AUTO`, `PNEZD`, `PENZD`, `PNEZ`, `PENZ`, `NEZ`, `ENZ`/`XYZ`, `NEZD`, `ENZD` | `AUTO` |
| `MAXEDGE` | longitud máxima de arista (0 = sin límite) | sin límite |
| `INTERVAL` | intervalo de curvas (secundarias) | 1 |
| `MAJOR` | una maestra cada n curvas (0 = ninguna) | 5 |
| `BASE` | cota de referencia de las curvas | 0 |
| `DUPLICATES` | `FIRST`, `LAST`, `AVERAGE` | `LAST` |
| `CRS` | CRS de los puntos, si no es el del dibujo | — |
| `SHOW` | componentes dibujados: `TIN`, `BORDER`, `MAJOR`, `MINOR`, `EDGES` (S4) separados por comas, `ALL` o `NONE` | todos menos `EDGES` |
| `SMOOTH` | suavizado de las curvas, 0–3 pasadas (S3) | 0 |
| `ANALYSIS` | `NONE`, `ELEVATION`, `SLOPE` (S4) | `NONE` |
| `BANDS` | número de bandas de elevación iguales, 2–20 (S4) | 6 |
| `SLOPES` | límites de las bandas de pendiente en %, ascendentes (S4) | `"0,2,5,10,15,25"` |

**Ejemplo**:

```text
GEOSURFACE CREATE Terreno "C:\topografia\levantamiento.csv" FORMAT PNEZD INTERVAL 0.5 MAJOR 5 MAXEDGE 25
```

**Sistema de coordenadas de los puntos**:
- Con `CRS id`, se reproyectan del CRS indicado al CRS del dibujo.
- Si el archivo es **longitud/latitud**, se reproyecta de WGS 84 al CRS del
  dibujo. Si el dibujo aún no tiene CRS, adopta la zona UTM del centro de
  los puntos, igual que `GEOIMPORT`.
- En otro caso, los puntos se toman **en las coordenadas del dibujo**, sin
  modificarlos.
- **La cota (z) no se modifica nunca.**

Se rechazan, con mensaje:
- un nombre repetido;
- un nombre con caracteres no válidos en una capa (solo letras, cifras,
  espacios, `-` y `_`);
- una opción o un valor no válidos;
- un archivo ilegible;
- un intervalo que daría más de 2000 niveles de curvas.

## 5. Cómo se guarda en el dibujo (Fase S2)

**Definición**, que es la fuente de verdad: un XRECORD por superficie en el
diccionario **`OCS_SURFACES`** del diccionario de objetos con nombre, igual
que la configuración geoespacial (`OCS_GEOSPATIAL`).

| Código | Valor |
|---|---|
| 1 | `OCS_SURFACE` |
| 90 | versión del formato (1) |
| 300 | nombre |
| 302 / 303 | archivo de origen y formato con que se leyó (informativos) |
| 70 | duplicados: 0 primero, 1 último, 2 media |
| 71 | maestra cada n curvas |
| 72 / 73 | componentes dibujados (bits: 1 TIN, 2 borde, 4 maestras, 8 secundarias, 16 aristas) / suavizado (S3; si faltan, todo visible menos aristas y sin suavizado) |
| 74 / 75 / 304 | análisis (0 ninguno, 1 elevación, 2 pendiente) / nº de bandas / rangos de pendiente en % (S4) |
| 40 / 41 | tolerancia de duplicados / longitud máxima de arista (0 = ninguna) |
| 42 / 43 | intervalo y cota base de las curvas |
| 10 (repetido) | cada punto, en coordenadas del dibujo |

- La **triangulación no se guarda**: se reconstruye desde los puntos y es
  determinista (la prueba de reapertura reconstruye y obtiene el mismo
  dibujo).
- DWG y DXF conservan los valores con precisión completa: la definición
  reabierta es idéntica a la guardada.

**Dibujo**: entidades normales, que cualquier lector DWG/DXF muestra.
Llevan la XDATA `OCS_SURFACE` con el nombre de la superficie y están en
capas propias, así que se pueden apagar o colorear por capa:

| Capa | Entidades | Color |
|---|---|---|
| `SURF-<nombre>-TIN` | triángulos: `PolyfaceMesh` de **como máximo 32 767 vértices**, el límite del formato (una superficie grande se reparte en varias mallas) | 8 |
| `SURF-<nombre>-BORDER` | borde exterior y de huecos: polilíneas 3D | 3 |
| `SURF-<nombre>-MAJOR` | curvas maestras: polilíneas con su cota como elevación | 30 |
| `SURF-<nombre>-MINOR` | curvas secundarias | 32 |

- `REBUILD` y `ERASE` sustituyen o borran **solo** las entidades de esa
  superficie.
- Cada orden es **un paso de deshacer** que incluye la definición y el
  dibujo.
- **Ninguna otra entidad se mueve** (prueba bit a bit).

## 6. Pruebas (S2)

| Prueba | Dónde |
|---|---|
| PNEZD con comas; separado por espacios con descripciones con espacios; tabulador con coma decimal; formatos explícitos (PNEZ y PENZ intercambian norte y este); encabezado en cualquier orden con `;`; detección de longitud/latitud; filas erróneas con su línea; comentarios; errores | `ocs_geo::surface::points` |
| Crear desde PNEZD: definición guardada, puntos sin modificar, malla con todos los triángulos, borde, curvas maestras con su cota | `app::geo_surface` |
| Puntos en longitud/latitud: el dibujo adopta UTM 14N y se reproyecta, sin tocar la cota | `app::geo_surface` |
| REBUILD con otras opciones y deshacer en un paso; ERASE y deshacer | `app::geo_surface` |
| Guardar y abrir **DWG y DXF**: definición idéntica, mismo dibujo, reconstrucción igual | `app::geo_surface` |
| 40 000 puntos: varias mallas, todas de ≤ 32 767 vértices, cada triángulo una sola vez | `app::geo_surface` |
| Errores: nombre repetido o no válido, superficie inexistente, valores no válidos, demasiadas curvas, archivo inexistente | `app::geo_surface` |
| Ninguna otra entidad se mueve | `app::geo_surface` |

## 7. Archivos (S2)

| Archivo | Cambio |
|---|---|
| `crates/ocs_geo/src/surface/points.rs` | **nuevo**: lector de archivos de puntos |
| `crates/ocs_geo/src/gis/csv.rs` | `split_line`, `number` y las listas de nombres de columna pasan a `pub(crate)`, para reutilizarlos |
| `src/app/geo_surface.rs`, `src/app/geo_surface/tests.rs` | **nuevos**: comando, almacenamiento, dibujo, pruebas |
| `src/app/mod.rs`, `src/app/geo_commands.rs`, `src/app/geo_tools.rs` | una línea cada uno: módulo, despacho y argumentos en línea del comando |
| `locales/*/opencadstudio.ftl` | grupo `geo-surface` (es-ES en español, el resto en inglés) |

## 8. Interfaz (Fase S3)

### Cinta: grupo *Surfaces* de la pestaña *Geospatial*

| Botón | Comando |
|---|---|
| Administrador de superficies | `GEOSURFACE` |
| Superficie desde CSV | `GEOSURFACE NEW` |
| Volumen desmonte/terraplén (S5) | `GEOSURFACE VOLUME` (abre el diálogo en *Nuevo volumen*) |
| Informe de superficies | `GEOSURFACE ?` |

Los iconos son propios (`assets/icons/geo/geo_surface*.svg`), con el estilo
de la aplicación.

### Diálogo *Superficies*

Inspirado en el Prospector de Civil 3D:

- **A la izquierda**: las superficies del dibujo y *+ Nueva superficie*.
- **Superficie seleccionada**:
  - **Propiedades**: puntos, triángulos, cota mínima, media y máxima, área
    en planta e inclinada, archivo y formato de origen.
  - **Definición**: longitud máxima de triángulo, duplicados.
  - **Estilo**: intervalo, maestra cada n, cota base, suavizado (ninguno, 1,
    2 o 3) y componentes visibles (triángulos, borde, curvas maestras y
    secundarias).
  - Botones **Ir a** (zoom a la superficie), **Borrar** y **Aplicar y
    reconstruir**.
- **Superficie nueva**: nombre, archivo de puntos (con **Examinar…**, que
  propone el nombre del archivo), formato (automático o `PNEZD`…), las
  mismas opciones y **Crear superficie**.

Cada acción **ejecuta el comando `GEOSURFACE`**, así que hace lo mismo que
escribirlo, queda en la línea de comandos y se deshace en un paso. El
resultado o el error aparece en el pie del diálogo.

### Estilos

- **Componentes**: un componente oculto no se genera. Cambiar el estilo
  regenera solo las entidades de esa superficie.
- **Suavizado**: corte de esquinas de Chaikin. Cada pasada sustituye cada
  segmento por sus puntos a 1/4 y 3/4. Mantiene la cota y los extremos de
  las curvas abiertas, sobre el borde. Es **solo de presentación**: la curva
  suavizada puede separarse ligeramente de la curva exacta del TIN, como en
  Civil 3D.

### Cota bajo el cursor

La barra de estado añade **`Z 12.345 Terreno`**: la cota de la superficie
bajo el cursor, interpolada en el triángulo. Va detrás de la latitud y
longitud, y aparece aunque el dibujo no tenga CRS.

- Las triangulaciones se guardan **en una caché por dibujo y superficie**.
  Se reconstruyen solo cuando cambia la definición: `REBUILD`, deshacer o
  abrir otro dibujo. La caché reconoce el contenido sin decodificarlo, por
  la dirección y la longitud de la lista de datos y unos valores de muestra.
- Tras `CREATE` o `REBUILD` se usa la triangulación recién creada. Al abrir
  un dibujo, se triangula la primera vez que se consulta: unos 0,6 s por
  cada 200 000 puntos en la versión de release.
- Una consulta cuesta menos de 1 µs.

### Pruebas (S3)

| Prueba | Dónde |
|---|---|
| Suavizado: extremos, cota, esquinas, curvas cerradas | `ocs_geo::surface` |
| `SHOW` y `SMOOTH`: componentes ocultos, más vértices al suavizar, guardado en la definición, `NONE`, valores no válidos | `app::geo_surface` |
| Barra de estado: cota y nombre bajo el cursor, nada fuera, con y sin CRS; caché tras borrar, deshacer y reabrir un DXF | `app::geo_surface` |
| Diálogo: formulario nuevo, examinar, crear, cambiar estilo y aplicar, ir a, error mostrado sin cambios, borrar, archivo inexistente, cerrar | `app::geo_surface` |
| Cada botón de la cinta ejecuta un comando conocido | `app::geo_panel` |
| Todas las etiquetas del diálogo están en el catálogo | `ui::window::geo_surface` |

### Archivos (S3)

| Archivo | Cambio |
|---|---|
| `crates/ocs_geo/src/surface/contours.rs` | `Contour::smoothed` |
| `src/app/geo_surface.rs` | estilos, caché, cota bajo el cursor, controlador del diálogo |
| `crates/ocs_ui/src/ui/window/geo_surface.rs` | **nuevo**: vista del diálogo |
| `src/app/geo_tools.rs` | la barra de estado añade la cota de la superficie |
| `src/app/geo_crs.rs` | `GeoState`: caché y estado del diálogo |
| `src/app/mod.rs`, `update/mod.rs`, `view/modal.rs`, `ui/window/mod.rs` | variante de diálogo y de mensaje (igual que GEOLAYERS) |
| `src/app/geo_files.rs` | selector de archivos de puntos |
| `crates/ocs_commands/src/modules/geospatial/mod.rs`, `src/locale_catalog.rs`, `assets/icons/geo/` | grupo de la cinta, etiquetas, iconos |
| `locales/*` | grupos `geo-surface` (estado) y `geo-surface-panel` (diálogo) |

## 9. Análisis (Fase S4)

### Bandas de elevación y de pendiente (`ocs_geo::surface::analysis`)

| Función | Resultado |
|---|---|
| `Tin::elevation_bands(límites)` | Una banda por intervalo `[límite k, límite k+1]`. Cada triángulo se **recorta entre los dos planos de cota**, así que los bordes de las bandas coinciden con las curvas de nivel |
| `Tin::slope_bands(límites)` | Una banda por rango de pendiente; la última no tiene límite superior. Cada triángulo tiene una sola pendiente y entra entero en su banda |
| `equal_breaks(mín, máx, n)` | `n` intervalos iguales |
| `Tin::edge_runs()` | Las aristas de los triángulos agrupadas en recorridos largos, cada arista una vez |

Cada banda devuelve su **área en planta** y sus **contornos cerrados**: los
exteriores en sentido antihorario y los huecos en horario.
- Los contornos se forman con las aristas de los trozos. Una arista
  compartida por dos trozos de la misma banda aparece una vez en cada
  sentido y se anula.
- Los puntos se identifican por vértice de la malla, o por arista de la
  malla y nivel, igual que en las curvas. Por eso la anulación es exacta,
  sin tolerancias.
- Los vértices colineales de los lados rectos se eliminan.

### En el dibujo

- Capa `SURF-<nombre>-ANALYSIS`, con un **45 % de transparencia** para que se
  vea el mapa debajo. Cada banda es un **sombreado sólido** de su color:
  - **elevación**: de azul (cotas bajas) a verde, amarillo y rojo (altas);
  - **pendiente**: de verde (llano) a amarillo, naranja y rojo (fuerte).
- Los sombreados se dibujan debajo de las líneas y se ven en todos los
  modos de vista, también en alambre 2D.
- Al crear o reconstruir, la línea de comandos lista cada banda con su rango,
  su área en planta y su porcentaje de la superficie.
- La **barra de estado** muestra la cota y la **pendiente** bajo el cursor:
  `Z 12.345 · 4.2 % Terreno`.

### Aristas de triángulos (`SHOW …,EDGES`)

Polilíneas 3D en la capa `SURF-<nombre>-EDGES`, agrupadas en recorridos
largos: unos 3 a 4 segmentos por polilínea. Así se ve toda la malla en
planta, mientras que el `PolyfaceMesh` de la capa `TIN` sirve para la vista
3D y sombreada. Están **desactivadas por defecto**, porque una superficie
grande tiene muchas aristas.

### Diálogo

La sección *Análisis* ofrece:
- *Bandas por*: ninguno, elevación o pendiente;
- el número de bandas de elevación;
- los rangos de pendiente;
- la casilla *Aristas de triángulos*.

Con un análisis activo, las propiedades de la superficie muestran la
**leyenda**: color, rango, área en planta y porcentaje de cada banda.

### Comprobación en la aplicación real

Con el levantamiento de 2400 puntos de Boca del Río sobre CARTO Voyager:

- **Elevación**, 6 bandas: anillos concéntricos alrededor del montículo
  (azul → rojo), cuyos bordes coinciden con las curvas. Las áreas suman la
  superficie (22,7 + 19,4 + 40,6 + 8,1 + 5,3 + 3,9 = 100 %).
- **Pendiente** `0,1,2,3,5`: llano en la cima y los bordes, laderas del
  montículo en naranja; ninguna zona supera el 5 %.
- **Aristas**: la malla completa visible en planta.

### Pruebas (S4)

| Prueba | Dónde |
|---|---|
| Bandas de un plano: franjas de igual área y rectángulos limpios; montículo: disco y anillo con hueco, áreas que suman la superficie; pendiente por rangos; recorridos de aristas | `ocs_geo::surface::analysis` |
| Análisis de elevación: 5 sombreados sólidos de colores distintos, cubren la superficie, capa transparente; `NONE` los quita | `app::geo_surface` |
| Análisis de pendiente con rangos propios, etiquetas, valores no válidos | `app::geo_surface` |
| Aristas: cada arista una vez, en pocas polilíneas, desactivadas por defecto | `app::geo_surface` |
| DWG y DXF: análisis y sombreados se conservan; la barra de estado da la pendiente | `app::geo_surface` |
| Diálogo: elegir análisis, aplicar, leyenda que suma el 100 % | `app::geo_surface` |

## 10. Volúmenes (Fase S5)

Equivale a la **superficie de volumen TIN** de Civil 3D: compara una superficie
**base** (terreno existente) con una **comparación**, que puede ser otra
superficie (proyecto, levantamiento posterior) o una **cota fija**
(explanada, plataforma).

### Motor (`ocs_geo::surface::volumes`)

| Función | Resultado |
|---|---|
| `Tin::difference(Reference::Surface(&otra))` | Superficie de diferencias `Δz = comparación − base` sobre la zona que cubren las dos; `None` si no se solapan |
| `Tin::difference(Reference::Elevation(z))` | Lo mismo frente a un plano horizontal a la cota `z` |
| `Tin::cut_fill()` | `Volumes { cut, fill, cut_area, fill_area, area_2d, min_dz, max_dz }` y `net()` = terraplén − desmonte |
| `Tin::cut_fill_bands()` | Las regiones de desmonte y terraplén, como contornos cerrados para un sombreado |

**Cálculo exacto, sin rejilla**:
- Cada triángulo de la base se recorta con los triángulos de la comparación
  que lo tocan (índice espacial). Las dos superficies son planas en cada
  trozo, así que Δz es exactamente lineal en él.
- Los trozos se sueldan por posición en una TIN normal: la de diferencias.
  Sus cotas son Δz, así que la consulta de cota devuelve Δz y sus curvas de
  nivel son líneas de igual desmonte o terraplén.
- **Desmonte** = volumen donde Δz < 0 (la comparación queda por debajo de la
  base). **Terraplén** = volumen donde Δz > 0. Los triángulos que corta la
  línea Δz = 0 se dividen por ella, y cada parte se integra de forma exacta.
- Todo se calcula relativo a una esquina de cada triángulo, para que las
  coordenadas UTM no pierdan precisión.

### Comando

```text
GEOSURFACE VOLUME nombre base comparación [INTERVAL m] [SHOW CUT,FILL,BORDER,CONTOURS]
GEOSURFACE VOLUME Movimiento Terreno Proyecto INTERVAL 0.5
GEOSURFACE VOLUME Explanada Terreno 6,5
GEOSURFACE REBUILD Movimiento [INTERVAL m] [SHOW …]
GEOSURFACE ERASE Movimiento        GEOSURFACE ? Movimiento
```

- La comparación es una superficie del dibujo o, si no existe ninguna con
  ese nombre, un número (la cota; se admite la coma decimal).
- `INTERVAL` es la separación de las curvas de Δz (0 = ninguna). `SHOW`
  admite `CUTFILL`, que equivale a `CUT,FILL`.
- `REBUILD` recalcula con las superficies **actuales**. Si cambia el
  proyecto, basta con reconstruir el volumen. Cada orden es un solo paso
  de deshacer.
- Superficies y volúmenes comparten los nombres: no puede haber una
  superficie y un volumen que se llamen igual.
- La línea de comandos informa del desmonte y el terraplén (m³ y m²), el
  neto, el área comparada y el rango de Δz.

### En el dibujo

| Capa | Contenido |
|---|---|
| `SURF-<nombre>-CUT` | Sombreado sólido **rojo** del desmonte, con un 45 % de transparencia |
| `SURF-<nombre>-FILL` | Sombreado sólido **azul** del terraplén, con un 45 % de transparencia |
| `SURF-<nombre>-BORDER` | Borde de la zona comparada |
| `SURF-<nombre>-DZ` | Curvas de igual Δz cada `INTERVAL` |

Todo es plano, a la cota mínima de la base. Las entidades llevan el
XDATA `OCS_SURFACE` = nombre, como las de las superficies.

**Definición**: un XRECORD en el mismo diccionario `OCS_SURFACES`,
etiquetado `OCS_VOLUME`. Contiene la base, la comparación, el estilo y los
**últimos resultados**, para que cualquier lector del archivo vea los
volúmenes.

| Código | Valor | Código | Valor |
|---|---|---|---|
| 1 | `OCS_VOLUME` | 44 | Cota de comparación |
| 90 | Versión | 45 / 46 | Desmonte / terraplén |
| 300 | Nombre | 47 / 48 | Área en desmonte / en terraplén |
| 305 | Superficie base | 49 | Área comparada |
| 306 | Superficie de comparación (vacía si es una cota) | 50 / 51 | Δz mínimo / máximo |
| 70 | 0 = superficie, 1 = cota | 72 | Componentes `SHOW` |
| 42 | Intervalo de Δz | | |

La TIN de diferencias no se guarda: se calcula al usarla y se guarda en
caché, igual que las superficies.

### Barra de estado y diálogo

- Sobre un volumen, la barra de estado añade Δz con signo:
  `Z 8.123 · 2.1 % Terreno · ΔZ -1.234 Movimiento`.
- El diálogo *Superficies* tiene una sección **Superficies de volumen**:
  - una lista de volúmenes y el botón *+ Nuevo volumen*;
  - el formulario de nuevo volumen: nombre, superficie base, comparación
    (otra superficie o *Cota fija…*), intervalo de Δz y componentes;
  - para el volumen seleccionado: desmonte y terraplén con su color, volumen
    y área, el neto, el área comparada y el Δz mínimo y máximo, con los
    botones *Ir a*, *Borrar* y *Recalcular*.

### Comprobación en la aplicación real

Terreno: los 2400 puntos de Boca del Río. Proyecto: una plataforma de
500 × 350 m (315 puntos, de 6,5 a 7,5 con pendiente hacia el este), sobre
CARTO Voyager.

| Volumen | Desmonte | Terraplén | Neto | Área comparada |
|---|---|---|---|---|
| `Movimiento` (Terreno → Proyecto) | 156 142,61 m³ en 90 250,7 m² | 51 676,37 m³ en 84 749,3 m² | −104 466,24 m³ | 175 000,0 m² (toda la plataforma) |
| `Explanada` (Terreno → cota 6,5) | 249 127,15 m³ en 207 609,5 m² | 196 840,63 m³ en 150 211,3 m² | −52 286,51 m³ | 357 820,9 m² (todo el terreno) |

- Las áreas de desmonte y terraplén suman exactamente el área comparada.
- En planta, el montículo queda en desmonte (rojo), rodeado por el
  terraplén (azul), con las curvas de Δz cada 0,5.
- Contra la cota 6,5, la zona baja del oeste queda en terraplén, y el
  montículo y el este, que es más alto, en desmonte.
- `GEOSURFACE ?` lista los volúmenes con sus resultados.

### Pruebas (S5)

| Prueba | Dónde |
|---|---|
| Plano contra cota: desmonte = terraplén = 6250 exactos; solo cuenta la zona solapada y es exacto entre planos; superficies curvas comparadas con un muestreo fino (±0,2 %); intercambiar las superficies intercambia desmonte y terraplén; una superficie consigo misma da 0; superficies separadas dan `None` | `ocs_geo::surface::volumes` |
| Volumen entre dos superficies CSV: resultados del motor, área solapada de 8000 m², sombreados cuyas áreas son las del informe, borde | `app::geo_surface` |
| Contra cota: el neto es igual a la integral `z·A − V` | `app::geo_surface` |
| `REBUILD` cambia el estilo; deshacer en un paso; con el proyecto 1 m más alto, el neto crece 8000 m³; `ERASE` deja las superficies | `app::geo_surface` |
| Errores: misma superficie, base o comparación que no existen, nombre ocupado, `INTERVAL` o `SHOW` no válidos, superficies sin solape | `app::geo_surface` |
| DWG y DXF: definición y dibujo idénticos; la barra de estado da Δz; al recalcular sale lo mismo | `app::geo_surface` |
| Diálogo: botón de la cinta, volumen entre superficies y contra cota, cambio de estilo, borrar, errores | `app::geo_surface` |

## 11. Superficies grandes (Fase S6)

### Medición antes de decidir

En release, sobre el DWG de Boca del Río con el mapa de fondo:

| Superficie | Crear | Vista (captura) |
|---|---|---|
| 40 000 puntos (≈ 80 000 triángulos) | 0,6 s | 0,3 s |
| 250 000 puntos (≈ 498 000 triángulos, 565 curvas) | 3,1–3,7 s | 0,3–0,56 s |

El `PolyfaceMesh` ya se triangula una vez y se sube a la GPU, donde se
reutiliza. Por eso **no se ha hecho un motor de dibujo propio**: tocaría el
núcleo con mucho riesgo para ganar poco. Las mediciones señalaron dos
problemas reales, y S6 resuelve esos dos.

### 1. Selección con índice espacial

> **Desde la base 2026.51:** OpenCADStudio trae su propio índice de triángulos
> por malla (`MeshLodSet::geometry_triangle_bvh`), y el de esta fase
> (`scene::pick::mesh_bvh`) se retiró. La prueba de 2000 rayos se conserva y
> comprueba ese índice. Lo que sigue, mediciones incluidas, describe la
> implementación original sobre 2026.45.

Al hacer clic o pasar el cursor, la selección probaba el rayo contra **todos**
los triángulos de cada malla que tocaba: 11,7 ms por movimiento del ratón
con 498 000 triángulos.

- Ahora, las mallas de más de 4096 triángulos usan una jerarquía de cajas
  (BVH, división por la mediana, hojas de 8 triángulos).
- La jerarquía se construye en el primer uso y se guarda en una caché por
  hilo de 32 entradas. La clave es la dirección y la longitud de los buffers
  de la malla más una muestra de su contenido, así que una malla nueva o
  editada crea su propia jerarquía.
- El resultado es **idéntico** al del recorrido completo:
  - las cajas se agrandan un poco hacia fuera;
  - un nodo solo se descarta si su caja empieza más lejos que el mejor
    impacto encontrado;
  - las hojas usan la misma prueba rayo–triángulo.
- La prueba lo comprueba bit a bit en 2000 rayos, en planta y oblicuos, sobre
  una malla en coordenadas UTM.
- Las mallas pequeñas siguen con el recorrido completo, sin cambios.
- Esto mejora la selección de **cualquier** malla grande del programa, no solo
  las superficies.

| 250 000 puntos | Antes | Ahora |
|---|---|---|
| Clic o paso del cursor | 11,7 ms | 1,7 ms (el primer uso construye el índice: 157 ms) |

### 2. Sin malla de triángulos por defecto en superficies grandes

Lo que pesa en el archivo y en la memoria es la malla: el DXF escribe un
VERTEX por vértice y otro por cara.
- Desde S6, una superficie **nueva de más de 100 000 puntos**
  (`LARGE_SURFACE`) creada sin `SHOW` no dibuja el componente TIN, y la línea
  de comandos lo avisa.
- Las curvas, el borde, el análisis, los volúmenes y la cota bajo el cursor no
  dependen de la malla, porque se calculan desde los puntos.
- `SHOW TIN` la dibuja cuando se quiera, por ejemplo para la vista 3D
  sombreada.
- En el diálogo pasa lo mismo mientras no se toquen las casillas de *Mostrar*
  del formulario nuevo.

| 250 000 puntos | Con malla | Sin malla (por defecto) |
|---|---|---|
| DWG | 19,4 MB · guardar 1,4 s · abrir 1,8 s | 3,8 MB · 0,15 s · 0,06 s |
| DXF | 140 MB · guardar 1,2 s · abrir 6,6 s | 18 MB · 0,38 s · 0,61 s |
| Crear (aplicación real) | 3,7 s | 1,65 s |
| Memoria añadida (aplicación real) | ≈ 640 MB | ≈ 120 MB |

La memoria del proceso también incluye el historial de deshacer: cada paso
guarda una copia del documento, igual que con cualquier otra orden.

### Pruebas (S6)

| Prueba | Dónde |
|---|---|
| La jerarquía da el mismo impacto que el recorrido completo, bit a bit, en 2000 rayos; se reutiliza en caché; las mallas pequeñas no la usan | `scene::pick::hit_test` |
| Superficie de 103 041 puntos: sin malla por defecto, con cota bajo el cursor, `SHOW TIN` la dibuja; una superficie pequeña conserva el valor por defecto completo | `app::geo_surface` |
| El diálogo no envía `SHOW` hasta que se toca | `app::geo_surface` |
| Medición bajo demanda: `cargo test --release --lib s6_large_surface_costs -- --ignored --nocapture` | `app::geo_surface` |

## 12. Limitaciones

- Sin **líneas de rotura**. Las fuentes acordadas son solo archivos CSV, pero
  `spade` las admite si más adelante se añaden polilíneas del dibujo.
- Los contornos no recortan triángulos: quitan los que tienen el centroide
  fuera, así que el borde resultante sigue las aristas de la malla. En S2
  todavía no se pueden indicar contornos desde el comando.
- Las curvas de nivel no se suavizan (fase S3, como opción de estilo).
- Con `SHOW TIN`, una superficie muy grande sigue ocupando mucho en DXF
  (140 MB con 250 000 puntos), porque el formato escribe un registro por
  vértice y por cara.
- En la vista 3D sombreada, la superficie se ve solo si dibuja su malla.
- Los volúmenes no se recalculan solos al cambiar sus superficies: hay que
  usar `GEOSURFACE REBUILD` sobre el volumen, como «Reconstruir» en Civil 3D.
- Volúmenes en unidades del dibujo al cubo (m³ con un SRC en metros).
