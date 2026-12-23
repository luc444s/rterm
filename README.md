# rterm

`rterm` es el núcleo mínimo de terminal propio de Roxi. Incluye una librería
Rust (edición 2024) y un binario `rterm` que lanza un programa en un PTY,
interpreta su salida ANSI/VT y la pinta en una ventana Wayland (`wl_shm`) o X11
(`x11rb` + MIT-SHM/PutImage) por CPU, sin `foot` y sin GPU.

## Alcance actual

- `grid`: pantalla de celdas con estilos (`Color::{Default, Indexed, Rgb}` y
  `Attrs`), cursor, caracteres anchos con celda de continuación, wrapping
  diferido, borrado, inserción/borrado de caracteres y líneas, scroll y
  `resize` preservando la región superior izquierda.
- `vt`: `Terminal` incremental sobre `vte::Parser` con `print`, controles C0,
  CSI de movimiento/edición/SGR, pantalla alternativa `?1049h/l`, visibilidad
  de cursor `?25h/l`, cursor keys `?1h/l`, modos de ratón
  `?1000/1002/1003/1006`, autowrap `?7h/l` y OSC ignorado.
- `pty`: `Pty` Linux basado en `posix_openpt`/`grantpt`/`unlockpt` y
  `fork`/`execvp`, sin shell intermedio, con tamaño inicial, `resize`,
  `write_all`, lectura del master, `try_wait`/`wait` y `kill`.
- `input`: codificación de teclas a secuencias VT (cursor normal/aplicación,
  edición, funciones, Ctrl/Alt y UTF-8).
- `mouse`: codificación de eventos a informes SGR `1006` (`ESC[<b;x;yM/m`).
- `render`: rasterizador software CPU con `ab_glyph` lazy (sin
  EGL/GL/Vulkan), render directo sobre el mmap del buffer Wayland sin `Canvas`
  intermedio ni copia, una sola pasada de fondo (sin doble fill), damage por
  filas, formatos `Argb8888` y `Rgb565`, caché de glifos por carácter y escala,
  colores `Default`/`Indexed` 0–255/`Rgb`, bold/dim aproximados, underline,
  reverse, celdas de continuación de anchos y cursor de bloque.
- `grid`: `Attrs` compacto (8 bytes) y `Cell` compacto (12 bytes) con flags y
  colores empaquetados; misma semántica ANSI/Unicode/wide/continuation.
- `font`: búsqueda de fuente monoespaciada en `--font`, `RTERM_FONT`, rutas
  comunes y fallback recursivo en `/usr/share/fonts`; la fuente se mapea con
  `mmap(PROT_READ, MAP_PRIVATE)` y `ab_glyph::FontRef` (sin copiarla al heap).
- `wayland`: backend mínimo con `wayland-client` + `wayland-protocols`
  (`xdg-shell`, `wl_shm`, `wl_seat`, `wl_output`, `wl_pointer`, `wl_keyboard`),
  un único buffer `wl_shm` por `memfd` reutilizado entre frames (se recrea al
  cambiar tamaño/escala solo cuando ya no está `busy`), render directo al mmap,
  `surface.damage()` solo por filas sucias, título `Roxi`, app_id `roxi`,
  `--format=auto|rgb565|argb8888` (auto usa RGB565 si el compositor lo anuncia;
  fallback automático a ARGB8888), sin frame callbacks en reposo y escala
  HiDPI entera por `--scale` o `wl_output`.
- `x11`: backend X11 CPU-only con `x11rb`, ventana override-redirect centrada,
  sin bordes y encima, ARGB8888 renderizado sobre segmento MIT-SHM (fallback
  PutImage), teclado por mapa X11 (XKB keymap del servidor) y ratón.
- `host`: detecta backend (`auto`), infiere `WAYLAND_DISPLAY` si el lanzador
  no lo trae, reutiliza los buffers de eventos de entrada y la copia previa del
  grid entre frames sin allocaciones por frame; `--single-instance` usa un
  `flock` en `$XDG_RUNTIME_DIR/roxi-desktop.lock`.
- `wayland_input`: teclado con `xkbcommon` (keymap del compositor,
  modificadores, cursor/edición/función, UTF-8, Ctrl/Alt) y ratón mapeado a
  celdas.
- `host`/`cli`: parseo de argumentos, entorno del hijo (`TERM`, `COLORTERM`,
  `COLUMNS`, `LINES`), bucle `poll(2)` multiplexando PTY, Wayland y
  `signalfd` (SIGINT/SIGTERM), y limpieza del hijo al salir.

## Uso

```sh
cargo build -p rterm
target/debug/rterm --backend=wayland -e roxi -show drun
target/debug/rterm --backend=x11 -e roxi -show drun
target/debug/rterm --backend=auto --single-instance -e roxi -show drun
```

Opciones: `--backend=auto|wayland|x11` (o `--backend wayland`),
`--format=auto|rgb565|argb8888`, `--single-instance`, `-e CMD [ARGS...]`,
`--cols N`, `--rows N`, `--font PATH`, `--font-px N`, `--key-repeat N`,
`--scale N`, `-f`/`--normal-window`, `--help`, `--version`.
Por defecto usa 88×22 celdas, `backend=auto` (prefiere Wayland si la sesión lo
indica o existe `WAYLAND_DISPLAY`/`wayland-0`; si no, X11 con `DISPLAY`) y
`--format=auto` (RGB565 si el compositor Wayland lo anuncia, si no ARGB8888;
X11 usa ARGB8888). `--format=rgb565` y `--format=argb8888` fuerzan cada formato
Wayland para benchmarks o comparaciones visuales; forzar RGB565 sin soporte o
en X11 es error. La falta de `-e` devuelve error con código distinto de cero.
`--single-instance` mantiene una sola ventana por sesión: si ya hay una abierta
(en cualquier escritorio), la cierra (SIGTERM y liberación del lock) y abre una
nueva ventana en el escritorio actual, de modo que `Super+D` siempre aparece en
el escritorio donde se pulsa. `--key-repeat N` fija la tasa de repetición de
teclas en eventos por segundo (por defecto 25; `0` la desactiva) tras 500 ms
iniciales; `rterm` sintetiza la repetición en el host para Wayland y pide
auto-repeat detectable al servidor en X11. En X11 la ventana por defecto es
override-redirect centrada y apilada encima; `-f` (o `--normal-window`) crea
una ventana normal gestionada por el gestor de ventanas: sin override-redirect
ni apilado forzado, con decoraciones del WM, redimensionable en incrementos de
celda y adaptando el grid y el PTY al tamaño de la ventana. En modo `-f`,
`--cols`/`--rows` se ignoran (se parte del grid por defecto 88×22 hasta que el
compositor/WM indique el tamaño) para que mande el tamaño real de la ventana.
En Wayland se dibuja una barra de título propia (CSD: título «Roxi», botón
maximizar y cerrar, arrastre para mover la ventana y bordes para redimensionar;
también se pide `xdg-decoration` servidor si el compositor lo ofrece) y se
adapta el grid a los configure del compositor en modo `-f`.

## Dependencias

Las dependencias directas son exactamente `libc`, `unicode-width`, `vte`,
`ab_glyph`, `wayland-client`, `wayland-protocols`, `xkbcommon` y `x11rb`.

En tiempo de ejecución Wayland necesita un compositor accesible (o
`$XDG_RUNTIME_DIR/wayland-0`) y X11 necesita `DISPLAY`; ambos usan una fuente
monoespaciada del sistema y `libxkbcommon` (Wayland). Todo el render es
CPU-only (`wl_shm` o MIT-SHM/PutImage), sin GPU; no se usan `winit`, `wgpu`,
`tokio`, `softbuffer`, EGL, Vulkan, OpenGL ni dmabuf.

## Tests

```sh
cargo test -p rterm
cargo clippy -p rterm --all-targets -- -D warnings
```

Cubren el núcleo de R1 (grid, vt, pty, input, mouse), render (colores,
relleno, atributos, caché de glifos, ARGB8888/RGB565, render por filas),
damage tracking por filas, layout compacto, CLI y los atajos de
ayuda/versión/error del binario.

## Estado y fases siguientes

Estado: proyecto independiente. El instalador de Roxi compila e instala
`rterm` junto a `roxi` y configura la entrada de escritorio y `Super+D`
detectando Wayland/X11. Resultados reales R3 vs R4 (RSS/PSS/USS, CPU,
arranque, render y bytes por frame) en [`RESULTS.md`](RESULTS.md).

Fuera de esta capa: backend fbdev/TTY, modo in-process de Roxi, IME
(`text-input-v3`), portapapeles, selección, scrollback persistente, reflow,
ligaduras, sixel, OSC 8, key-repeat, cursor parpadeante y configuración de
temas. (Wayland, X11 y `--backend=auto` ya están implementados.)
