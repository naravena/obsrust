# Fase 6 — Plan de prueba física de audio

**Estado:** preparado, no ejecutado con hardware. Las pruebas automáticas usan relojes controlados, sockets locales y señales sintéticas; no prueban sincronía A/V real ni estabilidad durante horas.

## Preparación y evidencias

- Usar Windows 10/11 y una configuración de prueba; no sobrescribir la configuración de producción.
- Anotar versión de Windows/FFmpeg, CPU, dispositivos y controladores, conexión USB/Bluetooth/HDMI, formato compartido WASAPI, cámara/pantalla, resolución y FPS configurados.
- Registrar el archivo de salida, mensajes finales, duración medida de parada y procesos restantes. Conservar los contadores PC antes de detener: continuidad, tardíos, solapados, discontinuidades y cola (frames de audio del formato nativo, no frames de vídeo).
- El pico PC es anterior al mute/ganancia global. Una lectura activa con el archivo silenciado no implica fallo del mute. Los micrófonos no tienen medidor numérico: tienen recepción de muestras y detección real de silencio < −60 dBFS durante al menos 1 s.
- No confundir silencio digital, silencio de continuidad por falta de paquetes WASAPI, ausencia de muestras recibidas por FFmpeg y desconexión.

## Casos

| Caso | Procedimiento | Evidencia y resultado esperado |
|---|---|---|
| PC sin micrófonos | Capturar sonido conocido, 10 s de silencio y sonido de nuevo. Repetir con salida a 44,1/48/96 kHz y mono/estéreo/multicanal cuando el dispositivo los permita. | Sin bloquear vídeo al silenciar los altavoces. Los paquetes SILENT y la ausencia de paquetes se distinguen en la observación. Volver a sonar no debe reproducir una cola antigua. Verificar el archivo, no solo el indicador. |
| Micrófonos independientes | Añadir A y B. Dar señal solo a A y luego solo a B, dejando >1 s de silencio en el otro. | La fila de cada entrada refleja su propia recepción/silencio. No dar por probado su nivel numérico: no se mide en la interfaz. Escuchar y analizar la mezcla resultante. |
| Mezcla y master | PC + A + B. Grabar con ganancia 100%, 50% y mute global, deteniendo/reiniciando entre ajustes. | Los ajustes afectan a toda la mezcla y solo a la captura siguiente. Todos los filtros de observación preceden al master. No hay un supuesto mute por pista ni edición en vivo. |
| Desfase inicial A/V | Pantalla + PC: reproducir un clip de referencia con destello y tono simultáneos. Cámara + micrófono: usar una claqueta visible/audible. Repetir varios inicios. | Medir los instantes de imagen y sonido del archivo. Registrar desfase inicial y su variación; el rebasing por entrada no garantiza alineación física inicial. |
| Deriva prolongada | Repetir marcadores de referencia al principio y a 5, 15, 30, 60 min; ampliar a 2–8 h si esas duraciones son requisito. Repetir con PC solo, micro solo y mezcla. | Registrar `delta_ms = t_audio_ms - t_video_ms` en cada marcador y `deriva_ms = delta_actual - delta_inicial`. Evaluar el crecimiento, las discontinuidades y el audio audible. **No declarar sincronía prolongada con una captura corta ni con el test aritmético de ocho horas.** |
| Desconectar micrófono | Retirar A durante PC + A + B y volver a conectarlo. | Aviso de dispositivo ausente o de falta de muestras. El supervisor detiene la captura si FFmpeg deja de recibir esa pista >3 s (10 s sin primeras muestras). No sustituye A por B ni reinicia automáticamente. Comprobar cierre del contenedor y ausencia de subida automática del volumen de PC/B al terminar A. |
| Cambiar salida predeterminada | Durante loopback, cambiar entre HDMI, auriculares y Bluetooth. Desconectar también el endpoint activo. | El ID del endpoint queda fijado al inicio. Se notifica el cambio/error y termina la captura; iniciar otra para adoptar la nueva salida. La comprobación de cambio se solicita cada 500 ms, pero el plazo físico depende de Windows/controlador. |
| Formato/servicio suspendido | Cambiar el formato compartido, suspender/reanudar o reiniciar el servicio de audio en un entorno de prueba. | Error visible si Windows invalida el cliente o sus timestamps. No inventar otro reloj ni cambiar a otro dispositivo. Documentar HRESULT y tiempo de cierre. |
| FFmpeg no consume TCP | Suspender únicamente el FFmpeg de captura de la prueba, o usar un consumidor local controlado que deje de leer. | Escritura con plazo total de 200 ms; cola propia ≤250 ms; no acumular indefinidamente. El supervisor intenta cerrar y aplica su timeout de 5 s; si debe forzar, informa de archivo posiblemente incompleto. |
| Sobrecarga | Carga CPU/E/S controlada mientras se captura. | Si un deadline de envío se retrasa >100 ms o hay saturación/descartes, se detiene con explicación. No se convierte una pausa larga en una ráfaga de audio. Los contadores son observaciones, no garantía de continuidad. |
| Parar/cerrar | Parar en silencio, con señal y durante el arranque; cerrar la ventana en las mismas condiciones. Repetir. | Sin espera de red en UI, sin sockets escuchando ni hilos/procesos propios pendientes. Comprobar decodificación del archivo. La cancelación descarta el PCM pendiente; medir también el último sonido y la cola final, no darla por conservada. |

## Registro de sincronización

| Configuración/dispositivos | Tiempo del marcador | t vídeo (ms) | t audio (ms) | Delta (ms) | Deriva desde inicio (ms) | Contadores/incidencias |
|---|---:|---:|---:|---:|---:|---|
| Pendiente | 0 min | | | | | |
| Pendiente | 5 min | | | | | |
| Pendiente | 30 min | | | | | |
| Pendiente | 60 min | | | | | |

## Límites que debe contrastar la prueba

La cola de 250 ms es la cola PCM propia, **no** un límite de latencia extremo a extremo. La ventana nominal de recepción de 50 ms introduce latencia. TCP/FFmpeg/driver/códec y el arranque secuencial de entradas añaden sus propios búferes. WAV transmite un reloj de muestras reconstruido, no timestamps QPC por paquete. DirectShow conserva sus timestamps nativos y cada entrada se rebasa de manera independiente; `aresample` sigue los timestamps de su entrada, no mide el desfase contra la imagen.

La aplicación cancela sockets y une captura/escritor en el supervisor, fuera de la UI. Una llamada nativa de un controlador que no retorna no se puede abortar de forma segura matando un hilo Rust; ese fallo extremo necesita verificarse con el hardware y podría requerir aislamiento en otro proceso. No se ha simulado un controlador de Windows colgado.
