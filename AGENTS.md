Trabaja en la aplicación OBS en Rust que está abierta en este workspace.

Contexto actual:
- Aplicación de escritorio para Windows, escrita en Rust con GPUI.
- FFmpeg es el motor de captura, composición, grabación y emisión.
- Ya existen captura de pantalla/cámara, selección de dispositivos, escenas, previsualización, grabación local y emisión RTMP, aunque no todas las funciones tienen la profundidad ni la fiabilidad de OBS.
- El código principal está concentrado en src/main.rs. También existen módulos como src/pc_audio.rs y src/text_input.rs.
- La configuración persistente está en capture-config.json. Mantén su compatibilidad con los archivos existentes.

Objetivo:
Convertir progresivamente el prototipo en una aplicación de captura y producción audiovisual que sea fiable, clara y cómoda de usar. La funcionalidad y la seguridad del flujo de audio/vídeo tienen prioridad sobre los adornos visuales.

Diseño:
- No uses Liquid Glass.
- Usa Fluent y los patrones de Windows como referencia, adaptados a GPUI y Rust.
- Referencias:
  - https://learn.microsoft.com/en-us/windows/apps/design/
  - https://learn.microsoft.com/en-us/windows/apps/design/basics/content-basics
  - https://www.figma.com/design/J6SYb9veVpu4fsTKhZpTXH/Windows-UI-kit--Community-?node-id=169220-31371
- No copies la pantalla genérica de Figma literalmente: adapta su estructura a escenas, fuentes, previsualización, mezcla de audio y controles de emisión.
- No afirmes que hay desenfoque Mica/Acrylic si GPUI no puede ofrecerlo de forma real.
- Define tokens semánticos para fondo, superficies, texto, bordes, acento, éxito, advertencia y error. Evita repartir colores y medidas arbitrarias por la interfaz.
- Mantén contraste, jerarquía tipográfica, foco de teclado, áreas interactivas claras y estados visibles.
- La previsualización debe seguir siendo el área visual dominante.

Reglas de trabajo:
- Ejecuta solo la fase que te pida. No empieces fases posteriores ni aproveches para hacer cambios no relacionados.
- Antes de editar, inspecciona el código implicado y explica brevemente el enfoque.
- Haz cambios pequeños y revisables. No reescribas toda la aplicación.
- Separa interfaz, estado de aplicación, dispositivos, escenas, audio, configuración y FFmpeg cuando corresponda.
- No cambies el comportamiento existente ni el formato de configuración durante una refactorización estructural.
- No añadas dependencias sin explicar por qué son necesarias.
- Una opción de interfaz no cuenta como funcional si no cambia realmente el flujo de captura, mezcla, grabación o emisión.
- Conserva los textos de la interfaz en español.
- Tras cada fase, ejecuta cargo fmt -- --check y cargo check. Añade pruebas focalizadas para la lógica nueva que pueda probarse sin hardware. No afirmes haber probado dispositivos físicos si no lo has hecho.

Al terminar cada fase, responde en español con:
1. Qué cambió.
2. Archivos modificados.
3. Verificaciones ejecutadas y su resultado.
4. Limitaciones o decisiones que quedan pendientes.
No repitas el análisis completo del proyecto en cada respuesta.

Referencia visual del proyecto: frame “01 · Espacio de trabajo listo” de Figma:
https://www.figma.com/design/ekNi887ehgIbjcW01E5SFA/Sin-t%C3%ADtulo?node-id=2-17

Adáptalo a Rust y GPUI; no copies React/Tailwind. Úsalo como objetivo visual progresivo. No muestres métricas ni controles como funcionales si no están conectados a datos y operaciones reales. Las funciones futuras deben quedar claramente identificadas o fuera de la interfaz. Comprueba el diseño al menos en 1600×1000 y en una ventana más pequeña; la previsualización debe seguir siendo legible.