# Rust Capture (GPUI)

Prototipo de grabacion/emision en Rust con interfaz GPUI y FFmpeg como motor multimedia. Es una aplicacion inicial de Windows, no un reemplazo completo de OBS.

## Funciones implementadas

- Captura de escritorio, ventana por titulo, region y camara DirectShow; se puede superponer una camara sobre la escena.
- Deteccion nativa de camaras y entradas de audio mediante las categorias DirectShow de Windows (sin analizar texto de FFmpeg), seleccion ciclica y botones para añadir/quitar camaras y microfonos.
- Grabacion MKV, MP4 o MOV y emision RTMP/FLV.
- Previsualizacion en vivo de la composicion activa (escritorio/camara y capas de escena), tambien durante la grabacion, compartiendo el mismo proceso FFmpeg para no abrir la camara dos veces. El monitor se actualiza a 8 fps y 640x360 para reducir carga.
- Mezcla de varios dispositivos de audio DirectShow con `amix`, mute y ganancia global.
- Escenas configurables con capas de imagen, texto y camara.
- Filtros de audio/video configurables con filtros FFmpeg.
- FPS, bitrate y formato de grabacion configurables.
- Configuracion persistida en `capture-config.json`.
- Seleccion de destino, modo de salida, escena, audio y volumen desde la interfaz.

Los cambios de fuente/escena/salida se aplican al iniciar la siguiente captura. La app no cambia de escena ni aplica mute en caliente.

## Aun no implementado

- Captura de audio del sistema integrada; requiere un dispositivo loopback de Windows seleccionado como dispositivo DirectShow.
- Captura de juegos por hook dedicado.
- Mezcla simultanea de varias fuentes de video, balance/solo por pista y medidores de nivel.
- Transiciones en vivo.
- Controles de volumen, mute y filtros individuales por pista; el prototipo solo tiene mute y ganancia global.
- Interfaz para editar URL RTMP, filtros, textos y rutas de overlays; esos valores avanzados se editan en `capture-config.json`.
- Sistema de plugins y soporte multiplataforma.

## Requisitos

- Rust estable reciente.
- Conexion a Internet en el primer inicio para descargar FFmpeg automaticamente. Se guarda en `%LOCALAPPDATA%\\RustCapture\\ffmpeg`; no hace falta instalarlo en `PATH`.
- Windows 10/11. GPUI esta en desarrollo activo; cambios en su API pueden requerir ajustar dependencias.

## Uso

```powershell
cargo run
```

Al abrirse, la app comprueba FFmpeg y lo descarga si hace falta; espera a que el estado indique que esta listo. En la interfaz pulsa **Detectar dispositivos**, selecciona una camara o entrada de audio y usa **Añadir camara a escena** o **Añadir microfono**. Para audio del sistema hace falta que Windows tenga instalado un dispositivo loopback compatible. Para streaming, cambia `stream_url` por la URL RTMP completa del servidor en `capture-config.json`. Los cambios de escena y fuente requieren detener y volver a iniciar la captura.

La descarga de FFmpeg se realiza desde un proveedor externo de compilaciones para Windows y ocupa decenas de MB. La app solo guarda `ffmpeg.exe` dentro de la carpeta de datos de usuario.

Ejemplo para texto en la escena:

```json
{"type":"text","text":"En directo","x":30,"y":30,"size":36}
```
