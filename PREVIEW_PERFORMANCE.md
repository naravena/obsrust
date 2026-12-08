# Fase 7 — rendimiento y estados de salida

## Medición previa (Windows, 8 de diciembre de 2026)

Se mantienen **1280×720 BGRA a 30 FPS**: 3.686.400 bytes/frame y
110.592.000 bytes/s (110,592 MB/s; 105,47 MiB/s). No se reduce calidad.

FFmpeg local; fuente `testsrc2` de 2560×1600 a 30 FPS, cuatro segundos
de medios, `-re`, x264 veryfast 4500k y filtro de preview habitual.
Una ejecución por variante, drenando stdout. CPU acumulada de todos los hilos
del proceso mediante GetProcessTimes, **no porcentaje CPU**:

| Variante inicial | Tiempo real (s) | CPU FFmpeg (s) | BGRA leído |
| --- | ---: | ---: | ---: |
| Solo previsualización | 3,6204 | 2,2812 | 442.368.000 bytes |
| Solo grabación | 3,5909 | 11,6250 | 0 |
| Grabación y previsualización | 3,6703 | 12,7031 | 442.368.000 bytes |

Son mediciones sintéticas puntuales, no un presupuesto garantizado. El arranque
de `-re` permite una ráfaga inicial: tiempo de medios no equivale a reloj.
No incluyen GPUI/GPU, DirectShow, gdigrab ni WASAPI.

## Lector y entrega de imágenes

Microbenchmark dev/debug: 600 frames, 2.211.840.000 bytes de una fuente de memoria
repetida; lectura, asignaciones y creación de imágenes, sin render GPU. Base
medida antes de sustituir el lector: asignaba un vector y creaba RenderImage
incluso con el canal lleno/cerrado. El consumidor rápido usa otro hilo y depende
de su planificación; son ejecuciones individuales, no medianas.

| Consumidor | Base (ms) | Nuevo, ejecución 1 (ms) | Nuevo, ejecución 2 (ms) |
| --- | ---: | ---: | ---: |
| No consume, canal lleno | 445,761 | 70,369 | 68,969 |
| Cerrado | 463,772 | 113,786 | 67,769 |
| Rápido | 225,951 | 332,820 | 308,758 |

**No hay mejora universal**: el caso rápido fue más lento. La mejora comprobada
es ante retraso/cierre: dos buffers con consumidor parado, uno con consumidor
cerrado; se conserva el último frame, no el antiguo. Solo los frames recogidos
se convierten en RenderImage, moviendo BGRA sin copia ni intercambio de canales.
No demuestra menor coste GPU ni mejor FPS de una cámara real.

Buzón de un frame y una notificación; el lector mantiene otro buffer. EOF/error
no bloquea con buzón lleno. Al cerrar el consumidor se drena stdout hasta recoger
FFmpeg, sin detener la salida codificada.

Se conserva un proceso compartido: evita abrir dos veces la cámara y mantiene
composición común. **No se aísla totalmente la grabación del coste del filtro y
muxer de preview**. El caudal por pipe sigue siendo 110,592 MB/s.

## Evidencia, límites y errores

- Preview activa: primer frame completo, no creación del proceso.
- Grabación/emisión activa: avance positivo del contador de paquetes de vídeo
  de la primera salida en un bloque completo de `-progress`. La salida codificada
  pasa a ser primera y la raw segunda para no confundir preview con archivo/RTMP.
  Se añade `-progress pipe:2 -stats_period 0.5`.
- La escritura RTMP local no verifica recepción remota; nunca se presenta como
  «conectado». Referencias primarias: [progress](https://www.ffmpeg.org/ffmpeg.html)
  y [print_report](https://github.com/FFmpeg/FFmpeg/blob/master/fftools/ffmpeg.c).
- Quince segundos sin confirmar inicio, o más de cinco sin avance tras inicio,
  producen error y solicitan la misma parada de Fase 1. RTMP limita E/S mediante
  `-rw_timeout 5000000`. No hay reconexión automática.
- Se conserva q, timeout de cinco segundos, kill/wait y unión de lectores/audio
  del supervisor existente. No hay un segundo mecanismo de cierre.
- Aviso persistente con código decimal/hexadecimal, causa y orientación para
  disco/permisos, encoder o conexión. Claves redactadas. Reiniciar preview no lo
  borra: se descarta explícitamente. Salida espontánea 0 tampoco equivale a éxito.

## Verificación y límites

Pruebas unitarias: estados, generaciones obsoletas, cierre antes de confirmar,
progreso incompleto/estancado, error persistente, categorías, códigos y claves;
BGRA sin copia, reutilización, último frame y EOF con consumidor cerrado/lleno.

FFmpeg real opcional: grabación sintética con preview cerrada, parada normal y
decodificación del archivo; encoder inexistente; directorio con extensión MKV
como destino (permiso denegado); conexión RTMP rechazada; servidor FFmpeg RTMP
en loopback, actividad positiva y desconexión del servidor. Procesos supervisados
y con límites. Disco lleno se prueba por clasificación, **no llenando el disco**.

```powershell
cargo fmt -- --check
cargo check
cargo test
$env:RUST_CAPTURE_TEST_FFMPEG = "$env:LOCALAPPDATA\RustCapture\ffmpeg\ffmpeg.exe"
cargo test -- --ignored --test-threads=1
cargo test preview_benchmark -- --ignored --nocapture
```

Pendiente: medición GPUI/GPU, pantalla/cámara/audio físicos, sesiones largas,
latencia extremo a extremo y servidor externo autenticado. No se afirma sincronía
ni entrega remota basándose en pruebas sintéticas. Sin métricas ficticias,
grabación/emisión simultáneas ni reconexión automática.
