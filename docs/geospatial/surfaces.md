# Superficies TIN

Superficies trianguladas (TIN) creadas a partir de puntos topográficos, al
estilo de Civil 3D. **La fuente de datos son archivos CSV.**

| Fase | Contenido | Estado |
|---|---|---|
| **S1** | Motor: triangulación, filtros, consultas, curvas de nivel, estadísticas | ✅ este documento |
| S2 | Importación CSV (con y sin cabecera: PNEZD, PENZD, ENZ…) y guardado en el DWG | pendiente |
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

## 3. Limitaciones (S1)

- Sin **líneas de rotura** todavía. Las fuentes acordadas son solo archivos
  CSV, pero `spade` las admite si más adelante se añaden polilíneas del
  dibujo.
- Los contornos no recortan triángulos: quitan los que tienen el centroide
  fuera, así que el borde resultante sigue las aristas de la malla.
- Las curvas de nivel no se suavizan (fase S3, como opción de estilo).
