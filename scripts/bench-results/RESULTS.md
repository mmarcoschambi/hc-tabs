# Bench: Alacritty + hc-tabs (A) vs herdr-app (B)

Fecha: 2026-11-27. Host: Ryzen 5 5500U, Windows 11 26300, pantalla 1366x768,
ambas ventanas maximizadas, mismo herdr-core 0.1.22, un solo suscriptor por corrida.
5 repeticiones por workload. Payload W1: 20.000 lineas RGB 24-bit (2,5 MB).

| Metrica                    | SUT A      | SUT B      |
| :------------------------- | ---------: | ---------: |
| pane (cols x rows)         | 195 x 42   | 200 x 120  |
| W1 burst (mediana)         | 71,9 ms    | 65,4 ms    |
| W1 throughput              | 27,06 MB/s | 29,75 MB/s |
| W1 streamed (1 write/linea)| 1790 ms    | 1108 ms    |
| W2 total (piso 2400 ms)    | 2402 ms    | 2403 ms    |
| W2 overhead sobre el piso  | 0,1 %      | 0,1 %      |
| W2 write max               | 2,92 ms    | 2,68 ms    |
| CPU cliente en W1          | 8,0 s      | 1,0 s      |
| RAM del cliente            | 48,3 MB    | 113,1 MB   |
| CPU idle                   | 0,0 %      | 0,0 %      |

Veredicto contra la matriz de decision: W1 empate tecnico (A +9,9 %, dentro del 15 %),
W2 los dos en el piso (nadie pierde el ritmo de 8 ms), W4 A pesa 2,3x menos RAM.

El costo del ConPTY #2 no aparece en throughput ni en frame pacing: aparece en
CPU por byte (8x) y en el camino de escrituras chicas (streamed +61 %).

No medido (requiere ojos, no instrumentos): flicker/tearing en W2, first_paint
< 50 ms al cambiar de tab y persistencia de [+300 lines] en W3. Para eso:
`scripts\bench.ps1 -Scroll` llena el historial e imprime el checklist.

Caveat: la geometria no es equivalente (filas 42 vs 120). Las columnas si (2,5 %).
herdr-app queda en 68 columnas con su panel "Changes" abierto y en 200x120 sin el.

---

# Auditoria de 5 puntos ciegos (2026-11-27, tarde)

Clientes medidos con pane limpio (pwsh sin agente) y un solo suscriptor.
Instrumentacion: `HC_TABS_BENCH=<archivo>` en hc-tabs (medicion, no comportamiento).

| Punto | Medicion | Veredicto |
| :--- | :--- | :--- |
| P1 identidad herdr-app | 1138 marcas `gpui`, `wgpu`, `dxgi`, 0 `msedgewebview2`/`WebView2Loader`; hijos: `herdr-core.exe connect` + `conhost` | nativo Rust+GPUI, OK |
| P1 CPU W1 (12,5 MB) | A: alacritty 1,0 s + hc-tabs 3,0 s = 4,0 s | B: herdr-app 1,0 s |
| P1 CPU W2 (300 frames x5) | A: alacritty 3,0 s + hc-tabs ~0,09 s | B: herdr-app 1,0 s |
| P2 latencia interna frame (hc-tabs) | p50 33,1 / p95 45,8 / p99 48,3 / max 62,8 ms (pacing primario 32 ms) | OK, es coalescing |
| P2 trabajo real por frame | parse p50 0,67 ms (p99 11,9 / max 36,0) + render p50 0,85 ms (p99 1,97 / max 5,59) | OK |
| P2 pacing alt-screen | latencia p50 baja a 16,7 ms (cap 16 ms) | OK, confirma pacing |
| P3 tabs en background | 2 productores continuos 15 s: hc-tabs CPU 0,000 s, RAM 31,7 MB WS / 20,3 MB priv sin cambios | OK, no parsea |
| P4 locks | unico Mutex del repo es el log (lib.rs:63-66); `vt` es dueno el hilo principal; solo mpsc | sin contencion de locks |
| P4 hold maximo por batch | parse max 36,0 ms + render max 5,6 ms (una iteracion del loop) | OK con caveat |
| P5 geometria | A alt-screen 1245 ms vs A primario 1330 ms (misma geometria) => pacing = 6 % | el resto no era filas |

W1 streamed, panes limpios: A 1330 ms (151x34) / 1245 ms alt-screen; B 1169 ms y 1066 ms (200x120).
Varianza entre corridas del mismo cliente: 9 %.
W1 burst: A 65,6-67,8 ms (29,7 MB/s) vs B 64,9-67,1 ms (29,0-30,0 MB/s). Empate.
W2 total: A 2401-2403 ms, B 2404 ms (piso 2400). Empate.
RAM WorkingSet (incluye scrollback propio de cada terminal): A 142,7 MB (alacritty 109) vs B 124,0 MB.

---

# Estado final de la fase de performance (2026-11-27)

Decision: no se forkea Alacritty ni se elimina ConPTY #2. El balance (RAM mucho
menor, cero costo en tabs de fondo, empate en fluidez real) cierra la pregunta.

Nota de lectura: la tabla del principio se midio con la TUI de pi animando dentro
del pane medido. Las cifras correctas de W1 streamed y del CPU del cliente son
las de la auditoria (1330 ms y 4,0 s, pane limpio), no 1790 ms y 8,0 s.

## Optimizacion pendiente: diff por fila en el Renderer

`Renderer::render_frame` (src/render.rs:144-398) **no** compara contra el frame
anterior: recorre las ~5.100 celdas del viewport y reemite cada celda no vacia
(render.rs:202 y 331), la barra de tabs completa (render.rs:168-170) y el `ESC[K`
de cada fila no tocada (render.rs:352-360). El unico estado del renderer es
`position` (render.rs:131-142). Lo que si existe: salto de celdas planas
(render.rs:246-252) y dedup de SGR dentro del frame (render.rs:290-330).

Consecuencia medida: los 3,0 s de CPU de Alacritty en W2 son parseo y pintado de
pantalla completa, porque el bench cambia toda la pantalla en cada frame.

Un diff por fila seria chico en el diff (~50 lineas: `Vec<u64>` de huellas por
fila y emitir solo las cambiadas) pero con superficie de invalidacion delicada
(overlays, badge [+N lines], prefijo ^A, cursor, resize, scroll, seleccion):
~60-90 lineas + 2-3 tests. Ganancia en uso real (1-3 filas de 34 cambiando): de
~2,6 KB a ~150-400 B por frame. No se implementa: no mueve ninguna metrica del
bench.

## W3 (percepcion) y los cuatro arreglos

Antes de los arreglos: el cambio de tab tardaba 1-5 ms del lado del cliente
(NextTab -> do_attach, 10 cambios medidos) y la persistencia de scroll funcionaba.
Lo que fallaba a ojo: un parpadeo en cada cambio y un reacomodo del contenido de
pi al entrar.

| Arreglo | Causa | Que se cambio |
| :--- | :--- | :--- |
| A parpadeo | el switch hace `vt.reset_state()` y se pintaba la grilla vacia con el presupuesto de primer pintado (hasta 150 ms) | no se pinta mientras no hay canal y no hay primer pintado; la espera se acota con `ATTACH_PAINT_GRACE` (250 ms) |
| B resize de mas | en cada AttachResult se mandaba `Frame::resize` aunque el tamano no hubiera cambiado | se compara contra lo ya impuesto y se omite |
| C replay con tamano viejo | el Term nuevo nace con el tamano del pane anterior (vt.rs:125-132) y el replay se dibujaba ahi | `vt.resize(t_cols, term_rows)` al adoptar el canal, antes de parsear el replay |
| D resize repetido | el core sigue reportando 200x120 para un pane ya achicado, asi que B nunca coincidia y el resize se mandaba en cada visita | el cliente recuerda el tamano que impuso (`pane_sizes`) y la ultima metadata del core; solo manda el resize si el core cambio de opinion |

Verificado por el usuario: sin parpadeo, y pi ya no se reacomoda al entrar.

## Estado del codigo

- `src/main.rs`: la instrumentacion de latencia vive detras de
  `feature = "bench"` (Cargo.toml). El release no la incluye: `HC_TABS_BENCH`
  aparece 0 veces en el binario y el tamano es identico (865.792 bytes).
- `cargo test`: 14 bloques en verde. `cargo build --release` limpio.
- Suite de bench versionable: `scripts/bench.ps1` (W1/W2/W4, invariantes,
  `-Compare`), `scripts/bench-load.ps1` (productor), `scripts/bench-tab.ps1`
  (Ctrl+Tab con foco verificado), `scripts/grab-window.ps1` (evidencia visual).
- `scripts/bench-results/*` ignorado por git salvo este archivo.

## Cierre: parpadeo y mezcla de panes al cambiar de tab

Medido con el cliente instrumentado (`HC_TABS_BENCH`), no por suposición:

| Observacion | Dato |
| :--- | :--- |
| Primer pintado de cada cambio de tab | 44-82 ms con `emitted=42 skipped=0`: el 100% de las filas |
| Chunks que manda el core al cambiar de tab | 2-3 de ~14 KB con pausas de 150-900 ms |
| Metadata de `t33` (pi) vs viewport | 195x42 vs 195x42: identicos |

Con eso quedaron descartados: filas salteadas por el diff, filas que sobreviven al
cambio (test `switching_to_a_pane_with_fewer_rows_leaves_no_leftovers`), mapeo del
scroll (`a_scrolled_view_paints_the_scrolled_rows_in_place`) y que el attach
redimensione el pane.

Arreglos que quedaron en el cliente:

1. `Renderer` con diff por fila (huella FNV-1a por fila): un tipeo pasa de 10.360 B
   a 343 B, y una pantalla quieta a 35 B.
2. Pasada de borrado previa en el primer frame tras invalidar: el frame empieza
   borrando todas las filas del viewport, asi que un frame aplicado a medias en el
   hop de ConPTY #2 solo puede dejar blanco, nunca el texto del tab anterior.
3. Cambio de tab: el primer pintado espera a que el replay se aquiete
   (`REPLAY_SETTLE` 40 ms, medido sobre pausas reales de 10.6/17.4/149/2 ms).

Lo que NO se arregla desde el cliente: pi y opencode redibujan su propia pantalla
en 2-3 tandas al recibir el replay (verificado tambien en herdr-app, binario GPUI
nativo), asi que el reacomodo de ~0.7 s es comportamiento de la app.
