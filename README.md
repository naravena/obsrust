# Rust Capture (GPUI)

Prototipo de escritorio para Windows en Rust/GPUI, con FFmpeg para composición,
previsualización, grabación y emisión. No es un reemplazo completo de OBS.

## Estado de verificación — Fase 8

Verificación ejecutada el **8 de diciembre de 2026**, en Windows, sin modificar
funcionalidad ni diseño. Un botón o un argumento construido no acreditan por sí
solos una captura física correcta.

| Comprobación ejecutada | Resultado | Alcance |
| --- | --- | --- |
| `cargo fmt -- --check` | Correcto | Formato Rust |
| `cargo check` | Correcto | Compilación y tipos; no ejecuta la interfaz |
| `cargo test -- --test-threads=1` | 111 aprobadas, 0 fallos, 5 omitidas | Modelo, persistencia, estados, audio controlado y ciclo de vida |
| `cargo test -- --ignored --test-threads=1` con FFmpeg local | 5 aprobadas, 0 fallos | Cuatro pruebas de integración sintética y un microbenchmark; sin hardware |

### Comprobado mediante código y pruebas automatizadas

- **Escenas y fuentes:** crear, renombrar, seleccionar, duplicar y eliminar escenas;
  orden, selección, visibilidad, bloqueo y geometría de capas; persistencia y
  compatibilidad de los campos antiguos y adicionales. Las pruebas de modelo no
  recorren todos los clics de la interfaz.
- **Composición sintética real de FFmpeg:** imagen BMP, texto literal y sus escapes,
  visibilidad y posición/dimensiones contrastadas con píxeles de la salida.
- **Grabación sintética:** MKV con H.264, avance de paquetes, parada solicitada y
  decodificación del archivo. Cerrar el consumidor de preview no bloquea la salida.
  MP4/MOV están contemplados por el constructor de argumentos, pero esta prueba
  no valida su finalización ni reproducción real.
- **Audio sintético/controlado:** mezcla, ganancia/mute global, observación por
  entrada, silencio/EOF, reloj y colas acotadas, deadlines TCP y cancelación.
  La prueba de ocho horas verifica aritmética, no ocho horas de captura física.
- **RTMP local:** un FFmpeg escucha como servidor de prueba; se confirma actividad
  del cliente y se comprueba el fallo al desconectar el servidor. También se prueba
  conexión rechazada. No acredita un servicio externo autenticado ni recepción
  audiovisual correcta en un reproductor remoto.
- **Errores y cierre:** encoder inexistente y destino no escribible con FFmpeg real;
  clasificación de disco lleno con datos controlados (no se llena el disco);
  estados de inicio/parada/fallo, códigos de salida y aviso persistente redactado.
  Procesos auxiliares controlados verifican q, timeout, cierre forzado, recogida
  del hijo, unión de lectores y rechazo de nuevos procesos al cerrar.
- **Configuración:** JSON inválido conservado, escritura temporal/reemplazo,
  escritura fallida, conflictos entre instancias, migración antigua, campos
  adicionales y DPAPI de Windows con recuperación y corrupción controladas.
- **Texto e interfaz:** índices Unicode del campo enmascarado y cálculos de layout
  para ventanas amplias/pequeñas. No equivalen a validar visualmente GPUI ni el
  cierre de una ventana durante captura física.

Referencias de pruebas: [config_tests.rs](src/config_tests.rs),
[core_tests.rs](src/core_tests.rs), [scene_tests.rs](src/scene_tests.rs),
[audio_tests.rs](src/audio_tests.rs), [output_tests.rs](src/output_tests.rs),
[ffmpeg_process.rs](src/ffmpeg_process.rs), [output_state.rs](src/output_state.rs),
[preview.rs](src/preview.rs) y [text_input.rs](src/text_input.rs).

### Implementado según el código; necesita dispositivos o validación manual

- Enumeración nativa DirectShow de cámaras/micrófonos y pantallas al arrancar,
  actualización cada cinco segundos y consulta manual. Se conservan preferencias
  y se muestran ausencias sin elegir automáticamente otro dispositivo.
- Captura gdigrab de escritorio/región y cámara DirectShow, fondo principal y capas
  de cámara/imagen/texto. Ventana por título es un destino heredado sin selector
  nuevo ni comprobación de que esa ventana siga existiendo.
- Selección de modos comunicados por la cámara. Su aceptación, FPS efectivo y
  calidad dependen del dispositivo/controlador: el análisis de modos sí está
  probado, una cámara física no en esta fase.
- Audio del PC mediante **WASAPI loopback integrado**, sin exigir un dispositivo
  DirectShow de loopback. Puede combinarse con micrófonos DirectShow. Hace falta
  contrastar señal, formatos, desfase A/V y cambios de endpoint físicamente.
- Inicio/parada manual de grabación o emisión y configuración de servidor/clave
  desde **Emisión**. No son ajustes ni cambios de escena en caliente: detener,
  editar y volver a iniciar. Ganancia/mute son de toda la mezcla y se aplican en
  la siguiente captura; no existen controles individuales en vivo.
- Layout con escenas/fuentes, preview, inspector y mezcla/salida; paneles plegables
  y anchura de inspector ajustable. No se garantiza que todo elemento sea
  redimensionable o que todo ajuste visual persista al reiniciar.

## Inicio y uso de prueba

Requiere Windows 10/11 y una instalación Rust con herramientas de compilación
para Windows. El proyecto usa GPUI desde Git; no se ha verificado aquí una
instalación limpia ni la descarga inicial de dependencias/FFmpeg.

```powershell
cargo run
```

La aplicación busca FFmpeg local y, si falta, intenta descargarlo a
`%LOCALAPPDATA%\RustCapture\ffmpeg`. La descarga necesita Internet y un proveedor
externo disponible; no está incluida en las pruebas sintéticas de esta fase.

Revisar primero los avisos de configuración/dispositivos. Elegir pantalla o cámara,
previsualizar, configurar audio y después iniciar **una** salida. El inspector
permite añadir imagen/texto y editar propiedades de capas compatibles. Los filtros
avanzados permanecen como valores de configuración; no se afirma que cualquier
cadena de filtro sea válida. La aplicación no incorpora un reproductor de archivos.

### Estados y rendimiento

- Preview activa requiere un frame BGRA completo; grabación/emisión activa requiere
  avance de paquetes codificados, no simplemente crear un proceso.
- «Emisión activa (FFmpeg)» significa actividad local, **no conectado ni recepción
  remota verificada**. El receptor de prueba debe comprobar imagen y sonido.
- Quince segundos sin confirmar inicio o más de cinco sin avance producen error
  y solicitan parada. El supervisor intenta finalizar y espera hasta cinco segundos
  antes de forzar y recoger el proceso. Ese límite no garantiza el tiempo total de
  una llamada nativa de controlador que no retorna.
- Un cierre forzado puede dejar el archivo incompleto. Los errores de salida,
  incluidos códigos, permanecen hasta descartarlos explícitamente; otros mensajes
  y el reinicio de preview no deben ocultarlos.
- Preview conserva **1280×720 BGRA a 30 FPS**, unos 110,592 MB/s sin comprimir.
  Un buzón conserva el último frame; reutiliza buffers ante retraso/cierre.
  Comparte proceso y filtros con la salida: no hay aislamiento total de carga.
  La medición sintética mejoró con consumidor lento/cerrado, pero empeoró con
  consumidor rápido. No se afirma una mejora universal ni FPS físico sostenido.
- No se muestran CPU, espacio libre ni frames de vídeo perdidos como mediciones.
  El audio PC sí tiene pico medido para PCM compatible y contadores de continuidad;
  los micrófonos tienen observación de recepción/silencio, no nivel numérico.

Mediciones y límites: [PREVIEW_PERFORMANCE.md](PREVIEW_PERFORMANCE.md).

## Configuración, grabaciones y claves

- Archivo canónico: `%LOCALAPPDATA%\RustCapture\capture-config.json`. En una
  instalación nueva, grabaciones en su subcarpeta `recordings`. Una configuración
  importada puede indicar otra carpeta; comprobar el destino mostrado al grabar.
- Las rutas relativas antiguas mantienen como base la carpeta de su configuración
  de origen, registrada en `_rust_capture_storage`; las absolutas se respetan.
  No se mueven ni borran vídeos ni archivos originales.
- Sin archivo canónico, se buscan configuraciones antiguas en carpeta del ejecutable,
  directorio de ejecución y proyecto. Una candidata válida se importa; varias
  requieren selección explícita. Para indicar la candidata:

```powershell
cargo run -- --migrate-config ".\capture-config.json"
```

- La importación explícita no reemplaza una configuración canónica existente.
  Un archivo inválido no se sustituye por valores predeterminados: se muestra el
  error y se bloquean guardado/captura hasta corregirlo y reiniciar.
- El guardado escribe y sincroniza un temporal en la misma carpeta antes del
  reemplazo nativo. Conserva campos adicionales y detecta cambios de otra instancia.
- Servidor/clave se editan desde **Emisión**. Se lee la URL antigua en texto plano;
  al guardar, `stream_url` usa `dpapi:v1:` con protección DPAPI por usuario. El JSON
  protegido normalmente requiere el mismo usuario/equipo. No editar ese bloque
  como URL ni esperar que versiones antiguas lo entiendan.
- Los originales antiguos no se modifican y pueden conservar claves en claro.
  La URL descifrada sigue en memoria y en argumentos del proceso FFmpeg; ocultarla
  en la interfaz/logs no garantiza ocultarla a herramientas de inspección de procesos.

## Pruebas manuales Windows — pendientes de ejecutar

Usar configuración y carpeta de prueba; anotar Windows/FFmpeg, dispositivos,
resolución/FPS, destino, mensajes y resultado. No registrar claves. Estos pasos
son **criterios de aceptación pendientes**, no resultados ya obtenidos.

| Caso | Acción | Comprobar y registrar |
| --- | --- | --- |
| Detectar | Abrir con cámara y micrófono conectados; actualizar dispositivos. | Nombres reales, pantallas, ausencia de duplicados y selección conservada al reiniciar. |
| Previsualizar | Seleccionar pantalla, después cámara con un modo anunciado; añadir imagen/texto. | Movimiento, colores, proporciones, orden/visibilidad y geometría; estado activo solo con imagen. Repetir a 1600×1000 y en ventana menor, plegando paneles. |
| Grabar | Activar PC y/o micrófono, grabar movimiento y sonido conocido, detener manualmente. Repetir MKV/MP4/MOV. | Ruta real, archivo no vacío, respuesta de UI y finalización sin error; no darlo por bueno solo por el indicador. |
| Reproducir | Abrir cada archivo en un reproductor externo. | Duración, principio/final, imagen, pistas audibles, mute/ganancia global en capturas separadas y desfase A/V con claqueta/destello-tono. |
| Emitir | Configurar servidor RTMP de prueba y clave de prueba; iniciar, ver en receptor y detener. | Recepción real de vídeo/audio, inicio/parada y error persistente al cortar servidor/red. No confundir actividad local con recepción. |
| Desconectar | Retirar cámara o micrófono durante preview y durante captura; cambiar endpoint PC. | Aviso, salida segura y archivo verificable; no sustitución silenciosa ni reconexión automática. Registrar plazos y si el cierre fue forzado. |
| Cerrar capturando | Cerrar la ventana durante arranque y durante grabación/emisión; repetir con señal y silencio. | UI no bloqueada, cierre/aviso de archivo incompleto, ausencia de procesos FFmpeg propios restantes y decodificación del archivo. Comparar PID antes/después, sin terminar procesos ajenos. |

Para sincronía prolongada, formatos WASAPI, sobrecarga y desconexiones detalladas:
[AUDIO_TEST_PLAN.md](AUDIO_TEST_PLAN.md). No declarar sincronía prolongada a partir
de una captura corta.

## Defectos, riesgos y funciones pendientes

- No se ha ejecutado en esta fase el recorrido manual completo de la interfaz con
  cámara/micrófono/pantalla físicos ni un servicio RTMP externo autenticado.
- Desfase inicial A/V, deriva prolongada, coste GPUI/GPU y estabilidad bajo carga
  no medidos físicamente. El test aritmético y las señales sintéticas no los avalan.
- Un controlador nativo que no retorna puede bloquear la unión de audio; no hay
  aislamiento del driver en otro proceso. Cancelar también puede descartar PCM
  pendiente: verificar el final audible del archivo.
- El estado RTMP no verifica recepción remota. No hay reconexión automática ni
  grabación y emisión simultáneas.
- No hay cambios de composición en vivo, transiciones, captura de juego por hook,
  navegador, audio de una ventana, plugins ni soporte multiplataforma comprobado.
- No hay volumen/mute/solo individual en vivo ni medidores numéricos de micrófono.
- MP4/MOV, combinaciones reales de cámaras y calidad/modos necesitan aceptación
  física. Ventana por título y filtros arbitrarios no cuentan con verificación
  completa. Disco lleno real y pérdida de energía no se han ensayado.

## Repetir las comprobaciones automatizadas

```powershell
cargo fmt -- --check
cargo check
cargo test -- --test-threads=1
# Solo si existe este FFmpeg; las pruebas no descargan uno.
$env:RUST_CAPTURE_TEST_FFMPEG = "$env:LOCALAPPDATA\RustCapture\ffmpeg\ffmpeg.exe"
cargo test -- --ignored --test-threads=1
# Para ver las mediciones del lector, sin hardware ni GPU:
cargo test preview_benchmark -- --ignored --nocapture
```

La Fase 8 solo actualiza documentación: no publica, hace push ni crea un release.
