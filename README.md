# Buscador

Buscador de archivos para Windows escrito en Rust. Lee directamente la tabla de
archivos de NTFS y busca en memoria. Sin telemetría ni conexiones de red.

## Estado

Fases 1 a 3: índice, motor de búsqueda, línea de comandos, servicio con
actualización en vivo y ventana de búsqueda.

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

## Ventana de búsqueda

`buscador-ventana` queda junto al reloj y aparece con **Alt+Espacio**. Necesita el
servicio en marcha para buscar; navegar por carpetas funciona sin él.

| Tecla | Acción |
|---|---|
| Entrar | Abre el archivo, o entra en la carpeta |
| Ctrl+Entrar | Muestra el elemento en el Explorador |
| Tab | Completa el nombre; en una carpeta, entra |
| Retroceso sin texto, Alt+← | Vuelve atrás |
| Alt+↑ | Sube a la carpeta que contiene la actual |
| Ctrl+C | Copia la ruta, o el texto seleccionado |
| Esc | Borra el texto y después oculta la ventana |

Una operación como `(1250+380)*1,16` muestra su resultado, y Entrar lo copia.

Los ajustes son opcionales y van en `%LOCALAPPDATA%\Buscador\ajustes.txt`. Se leen
al abrir el programa:

```
atajo = ctrl+mayús+f
tema = oscuro
idioma = es
win_s = sí
```

Sin ellos, el tema y el idioma son los de Windows. `win_s` usa Win+S en lugar de la
búsqueda de Windows mientras el programa está abierto, sin cambiar el sistema.

La ventana se dibuja con Direct2D sobre la composición de Windows, sin webview. El
fondo es translúcido en Windows 11 si los efectos de transparencia están activos, y
liso en otro caso. Los lectores de pantalla todavía no pueden leer su contenido.

## Servicio

Mantiene el índice al día y responde a las búsquedas sin que quien busca necesite
permisos de administrador. Puede probarse en primer plano, sin instalar nada,
desde una consola de administrador:

```powershell
buscador-servicio consola
```

Y, desde otra consola normal:

```powershell
buscador vivo
```

`buscador-servicio instalar --usuario SID` lo instala y `desinstalar` lo elimina
todo: el servicio y `Archivos de programa\Buscador`. El SID propio se obtiene con
`whoami /user`. Con `autorizar --usuario SID` y `desautorizar --usuario SID` se
añaden o quitan otros usuarios sin reinstalar.

**Unidades.** NTFS se sigue con el diario de cambios (USN Journal). exFAT y FAT32
se vigilan con `ReadDirectoryChangesW`. Si el diario se desborda o se recrea, se
vuelve a indexar mientras el índice anterior sigue respondiendo. Las unidades de
red y ReFS las indexará la interfaz con los permisos de cada usuario.

**Seguridad.**

- Cada usuario autorizado tiene su propio pipe. Solo él y el sistema pueden
  abrirlo, y nunca desde la red.
- El cliente comprueba que el pipe lo creó el servicio antes de usarlo.
- Solo se muestran archivos cuyas carpetas podría listar ese usuario, desde la
  raíz. El número total de coincidencias también lo respeta. Si no se pueden leer
  los permisos de una carpeta, su contenido no se muestra.
- exFAT y FAT32 no guardan permisos: su contenido lo ven todos los autorizados.
- El registro de actividad no incluye nombres de archivo ni búsquedas.
- El servicio instalado conserva solo dos privilegios: `SeBackupPrivilege` y
  `SeChangeNotifyPrivilege`.

## Estructura

| Ruta | Contenido |
|---|---|
| `crates/core/src/ntfs.rs` | Lectura y análisis de la MFT |
| `crates/core/src/walk.rs` | Recorrido paralelo para el resto de unidades |
| `crates/core/src/index.rs` | Índice en columnas contiguas |
| `crates/core/src/search.rs` | Búsqueda, clasificación y cancelación |
| `crates/core/src/storage.rs` | Copia del índice en disco |
| `crates/core/src/access.rs` | Qué entradas puede ver cada usuario |
| `crates/core/src/protocol.rs` | Mensajes entre el servicio y sus clientes |
| `crates/core/benches/algoritmos.rs` | Comparación de escaneo, trigramas y FST |
| `crates/win` | Envoltorios seguros de Windows: diario, pipes, permisos |
| `crates/service` | Servicio: seguimiento de unidades, servidor e instalación |
| `crates/ui` | Ventana de búsqueda: estado, dibujo y tareas |
| `crates/cli` | Línea de comandos, mediciones y verificación |

`unsafe` solo aparece en `crates/win`, con cada bloque justificado. `core` lo
prohíbe.

Las pruebas que leen el volumen real necesitan una consola de administrador:

```powershell
cargo test --release -p buscador-win -p buscador-service -- --ignored --nocapture
```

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

## Resultados de la fase 2

Mismo equipo, servicio en primer plano y cliente sin permisos de administrador.

| Medida | Resultado | Meta |
|---|---|---|
| Búsqueda por tecla de extremo a extremo, p99 | 7,2 ms (máximo 10,9) | 10 ms |
| Un cambio aparece en la búsqueda | 0,26 s (máximo 0,28) | |
| Ráfaga de 5000 archivos nuevos | completa 0,01-0,1 s después | |
| Indexar desde cero | 3,2 s | 15 s |
| Arrancar con el índice guardado | 0,2-0,6 s | |
| CPU en reposo | 0,1-1,6 % de un núcleo | ≈ 0 % |
| Memoria del proceso | 110 MB | 200 MB |

Windows puede pasar a los núcleos lentos un programa que no está en primer plano.
El servicio pide velocidad normal para evitarlo: sin ello, el p99 subía a 17,5 ms.

Tras miles de cambios, una parada y un arranque, de 1,4 millones de entradas solo
entre 4 y 6 no coincidían con el estado del disco, en archivos que otros programas
sustituyen continuamente y mientras el seguimiento ya estaba detenido.

Instalado como servicio real, los tiempos son los mismos (p99 de 7,5 ms). Se
recupera de un cierre forzado y al desinstalarlo no deja servicio, carpeta ni
procesos.

Privacidad, probada con una segunda cuenta de Windows sin permisos de
administrador: no vio un archivo guardado en el perfil de otro usuario ni pudo
abrir su pipe. Al abrir después las carpetas de unos 20.000 resultados
aparecieron 10 que el Explorador no deja listar, en una carpeta del sistema. Ya
está corregido: comparado con lo que Windows permite en 206.383 carpetas, el
filtro coincide en todas.

Al verificar desde una aplicación empaquetada (MSIX), Windows le muestra una
vista combinada de `AppData`. El recorrido ve entonces rutas que en la MFT están
en `AppData\Local\Packages\<app>\LocalCache`; no son archivos perdidos.

## Resultados de la fase 3

Mismo equipo, con 1,4 millones de entradas. Se escribe en la ventana real y se mide
desde la tecla hasta entregar el dibujo a Windows; no incluye lo que tarda la
pantalla en mostrarlo.

| Medida | Resultado | Meta |
|---|---|---|
| Tecla hasta dibujar los resultados, p99 | 8,8 ms (máximo 14,5 en la primera búsqueda) | 10 ms |
| Mostrar la ventana | 4,7 ms (máximo 6) | 50 ms |
| CPU con la ventana oculta | 0-0,2 % de un núcleo | ≈ 0 % |
| Memoria de la ventana | 73 MB | |

Son 312 teclas. En cuatro series de 156 a 312 teclas, tres quedaron entre 8,8 y
9,2 ms y una subió a 13. La suma de servicio y ventana ronda los 180 MB.

Se repite con `buscador-ventana medir ARCHIVO`; `buscador-ventana capturas CARPETA`
dibuja escenas de ejemplo sin mostrar nada en pantalla.
