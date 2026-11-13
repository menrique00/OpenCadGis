# Superficies TIN

Superficies trianguladas (TIN) creadas a partir de puntos topográficos, al
estilo de Civil 3D. **La fuente de datos son archivos CSV.**

| Fase | Contenido | Estado |
|---|---|---|
| **S1** | Motor: triangulación, filtros, consultas, curvas de nivel, estadísticas | ✅ este documento |
| **S2** | Importación CSV (con y sin cabecera: PNEZD, PENZD, ENZ…), comando `GEOSURFACE`, guardado en el DWG | ✅ |
| S3 | Comando `GEOSURFACE`, cinta, diálogo, estilos, cota bajo el cursor | pendiente |
| S4 | Análisis de elevación y pendiente (bandas) | pendiente |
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

| Opción | Valores | Por defecto |
|---|---|---|
| `FORMAT` | `AUTO`, `PNEZD`, `PENZD`, `PNEZ`, `PENZ`, `NEZ`, `ENZ`/`XYZ`, `NEZD`, `ENZD` | `AUTO` |
| `MAXEDGE` | longitud máxima de arista (0 = sin límite) | sin límite |
| `INTERVAL` | intervalo de curvas (secundarias) | 1 |
| `MAJOR` | una maestra cada n curvas (0 = ninguna) | 5 |
| `BASE` | cota de referencia de las curvas | 0 |
| `DUPLICATES` | `FIRST`, `LAST`, `AVERAGE` | `LAST` |
| `CRS` | CRS de los puntos, si no es el del dibujo | — |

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
| `src/app/mod.rs`, `src/app/commands/mod.rs`, `src/app/geo_tools.rs` | una línea cada uno: módulo, despacho y argumentos en línea del comando |
| `locales/*/opencadstudio.ftl` | grupo `geo-surface` (es-ES en español, el resto en inglés) |

## 8. Limitaciones

- Sin **líneas de rotura**. Las fuentes acordadas son solo archivos CSV, pero
  `spade` las admite si más adelante se añaden polilíneas del dibujo.
- Los contornos no recortan triángulos: quitan los que tienen el centroide
  fuera, así que el borde resultante sigue las aristas de la malla. En S2
  todavía no se pueden indicar contornos desde el comando.
- Las curvas de nivel no se suavizan (fase S3, como opción de estilo).
- Por ahora la superficie solo se maneja con el comando. El diálogo, la
  cinta, los estilos y la cota bajo el cursor son la fase S3.
- Una superficie muy grande (cientos de miles de puntos) ocupa mucho en el
  archivo, porque guarda sus puntos y sus mallas, y se dibuja como
  entidades normales. El dibujo en GPU propio es la fase S5.
