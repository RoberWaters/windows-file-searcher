# Buscador

Buscador de archivos para Windows escrito en Rust. Lee directamente la tabla de
archivos de NTFS y busca en memoria. Sin telemetría ni conexiones de red.

## Estado

Fase 1: índice, motor de búsqueda y línea de comandos. Todavía no hay servicio,
actualización en vivo ni interfaz.

## Compilar

Requiere Rust estable y las herramientas de C++ de Visual Studio con el SDK de
Windows.

```powershell
cargo build --release
cargo test
cargo bench
```

## Usar

Leer un volumen NTFS en bruto exige una consola de administrador. Cualquier otra
carpeta o unidad se indexa sin permisos especiales con `--carpeta`.

```powershell
buscador indexar --unidad C
buscador indexar --carpeta D:\
buscador buscar informe 2024
buscador consola
buscador medir --unidad C --verificar --informe datos\informe.txt
```

El índice contiene los nombres de todos los archivos del volumen, también los de
otros usuarios. Por defecto se guarda en `datos\`, que git ignora.

## Estructura

| Ruta | Contenido |
|---|---|
| `crates/core/src/ntfs.rs` | Lectura y análisis de la MFT |
| `crates/core/src/walk.rs` | Recorrido paralelo para el resto de unidades |
| `crates/core/src/index.rs` | Índice en columnas contiguas |
| `crates/core/src/search.rs` | Búsqueda, clasificación y cancelación |
| `crates/core/src/storage.rs` | Copia del índice en disco |
| `crates/core/benches/algoritmos.rs` | Comparación de escaneo, trigramas y FST |
| `crates/cli` | Línea de comandos, mediciones y verificación |

`core` prohíbe `unsafe`. En la CLI solo aparece en `memory.rs`.

## Resultados de la fase 1

Medidos en un i5-1335U con NVMe, enchufado, sobre un volumen real de 1.419.772
entradas (MFT de 1,56 GB).

| Medida | Resultado | Meta |
|---|---|---|
| Búsqueda por tecla, p99 | 7,4 ms (máximo 11,2) | 10 ms |
| Búsqueda por tecla, p99 con 4 hilos | 13,9 ms | 10 ms |
| Indexación | 4,6 s la primera vez, 1,9 s después | 15 s |
| Memoria del índice | 87 MB | 200 MB |
| Cargar el índice guardado | 38 ms | |

Se eligió el escaneo paralelo: iguala a los trigramas en consultas comunes, no
gasta memoria adicional y sirve para una o dos letras. El FST tarda unos 500 ms
en buscar una subcadena.

Al verificar desde una aplicación empaquetada (MSIX), Windows le muestra una
vista combinada de `AppData`. El recorrido ve entonces rutas que en la MFT están
en `AppData\Local\Packages\<app>\LocalCache`; no son archivos perdidos.
