# rterm results

## Host terminal `rterm`: comparativa R3 vs R4

Mediciones reales realizadas en la misma máquina (`aarch64`, Debian 13,
GNOME/mutter Wayland, escala 2×, ventana 88×22, binarios `release`):

- **R3:** `/tmp/opencode/rterm-r3` (binario release preservado antes de R4).
- **R4:** `target/release/rterm` con `--format=auto` (RGB565 en mutter),
  `--format=rgb565` y `--format=argb8888`.
- Hijo: `/usr/local/bin/roxi -show drun`; fuente DejaVuSansMono 16 px lógico
  (célula 20×38 px físicos); frame de 1760×836 px.
- Memoria: 2,5 s de calentamiento y muestra de 2 s; RSS de
  `/proc/<pid>/status`, PSS/USS de `/proc/<pid>/smaps_rollup` (USS =
  Private_Clean + Private_Dirty); CPU de los ticks de `/proc/<pid>/stat`.
- Arranque: 25 ejecuciones por configuración, tiempo desde `spawn` hasta la
  aparición del mapeo `memfd:rterm-shm` (primer frame listo para presentar).
- Render: harness Rust con un grid representativo de 88×22 y caché caliente;
  mediana de 7 muestras × 1000 frames completos o × 2000 filas. Los bytes
  indicados son las escrituras de framebuffer de las pasadas de fondo/celdas
  (el blending de glifos añade una fracción pequeña).

### Memoria y CPU ociosa

| Configuración | `rterm` RSS/PSS/USS (MiB) | `roxi` RSS/PSS/USS (MiB) | Total RSS/PSS/USS (MiB) | Buffer `wl_shm` | CPU ociosa |
| --- | ---: | ---: | ---: | ---: | ---: |
| R3 (ARGB8888) | 7,95 / 4,39 / 1,55 | 1,06 / 0,52 / 0,52 | **9,01 / 4,92 / 2,070** | 5,61 MiB | 0,00 % |
| R4 `auto` (= RGB565) | 4,90 / 2,71 / 1,27 | 1,06 / 0,52 / 0,52 | **5,96 / 3,23 / 1,785** | **2,81 MiB** | 0,00 % |
| R4 `--format=rgb565` | 4,90 / 2,71 / 1,27 | 1,06 / 0,52 / 0,52 | **5,96 / 3,23 / 1,781** | 2,81 MiB | 0,00 % |
| R4 `--format=argb8888` | 7,71 / 4,11 / 1,27 | 1,07 / 0,53 / 0,52 | **8,77 / 4,64 / 1,789** | 5,61 MiB | 0,00 % |

El objetivo de ~3,5 MiB PSS totales se cumple con **3,23 MiB PSS** en R4
auto/RGB565, manteniendo **0,00 %** de CPU ociosa. USS total baja de 2,070 a
1,785 MiB (fuente mapeada, grid compacto y heap menor).

### Latencia de arranque (mediana de 25 ejecuciones)

| Configuración | Mediana | Mínimo | p95 | Máximo |
| --- | ---: | ---: | ---: | ---: |
| R3 | 9,16 ms | 6,19 ms | 10,52 ms | 13,97 ms |
| R4 `auto` | 9,32 ms | 6,00 ms | 11,83 ms | 12,87 ms |
| R4 `--format=rgb565` | 9,21 ms | 5,88 ms | 10,92 ms | 13,04 ms |
| R4 `--format=argb8888` | 9,10 ms | 5,98 ms | 10,45 ms | 12,33 ms |

Las diferencias están dentro del ruido de arranque de `roxi` + compositor
(~9 ms); R4 no introduce regresión de arranque.

### Latencia de render y memoria escrita por frame

| Render | Latencia por frame | Bytes de fondo/celdas escritos | vs R3 |
| --- | ---: | ---: | ---: |
| R3 frame completo ARGB8888 | 560,1 µs | 11 770 880 B (2 pasadas) | — |
| R4 frame completo ARGB8888 | 452,5 µs | 5 885 440 B (1 pasada) | −19,2 % tiempo / −50,0 % bytes |
| R4 frame completo RGB565 | 408,1 µs | 2 942 720 B (1 pasada) | −27,1 % tiempo / −75,0 % bytes |
| R4 una fila sucia ARGB8888 | 17,8 µs | 267 520 B (1/22 de pantalla) | −96,8 % tiempo / −97,7 % bytes |
| R4 una fila sucia RGB565 | 16,0 µs | 133 760 B (1/22 de pantalla) | −97,1 % tiempo / −98,9 % bytes |

`--format=auto` eligió RGB565 en este compositor (`wl_shm.format` anuncia
`RG16`), con fallback automático a ARGB8888 si no se anuncia. RGB565 reduce la
precisión de color a 16 bits; ARGB8888 queda disponible con
`--format=argb8888` para comparación visual o máxima fidelidad de color. La
geometría, antialias, atributos, Unicode y temas se conservan en ambos.

## Validación cruzada x86_64 e i686 (QEMU user-mode)

Se instalaron los targets de Rust `x86_64-unknown-linux-gnu` e
`i686-unknown-linux-gnu`, los compiladores cruzados de Debian
(`x86_64-linux-gnu-gcc` / `i686-linux-gnu-gcc`), `qemu-user` y los registros
`binfmt_misc` para ejecutar binarios x86_64/i686 sobre el host `aarch64`
(con `QEMU_LD_PREFIX=/usr/x86_64-linux-gnu` o `/usr/i686-linux-gnu`).

Resultados reales:

| Validación | `x86_64-unknown-linux-gnu` | `i686-unknown-linux-gnu` |
| --- | ---: | ---: |
| `cargo test -p roxi` completo (unit + integración) | **123 passed, 0 failed** | **123 passed, 0 failed** |
| `cargo build --release -p roxi` | PASS | PASS |
| Tamaño `target/<target>/release/roxi` | 574 456 bytes | 572 472 bytes |
| `roxi --version` ejecutado bajo QEMU | `roxi 0.1.0` | `roxi 0.1.0` |
| `cargo check -p rterm --target <target>` | PASS | PASS |
| Enlazar/ejecutar `rterm` para `<target>` | No validado: falta `libxkbcommon` para la arquitectura objetivo en el sysroot cruzado (`cannot find -lxkbcommon`) | Igual que x86_64 |

Notas honestas:

- La ejecución fue con **emulación QEMU user-mode** sobre `aarch64`, no en
  hardware x86_64/i686 nativo; sirve para validar compilación, FFI, PTY/TUI y
  lógica, no para comparar rendimiento.
- El paquete `roxi` tiene cero dependencias Cargo; el workspace incluye `rterm`,
  cuyas 8 dependencias directas (`ab_glyph`, `libc`, `unicode-width`, `vte`,
  `wayland-client`, `wayland-protocols`, `xkbcommon`, `x11rb`) sí aparecen en
  `Cargo.lock` con sus transitivas.
- `rterm` solo se comprobó con `cargo check` en ambas arquitecturas; su
  backend Wayland/X11 no se ejecutó en x86_64/i686 en este entorno.

## Cross-architecture note

`rterm` was `cargo check`ed for `x86_64-unknown-linux-gnu` and `i686-unknown-linux-gnu`; linking/running those targets was not validated because the cross sysroot lacked target `libxkbcommon`. See the Roxi repository history for the shared validation log.
