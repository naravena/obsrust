mod pc_audio;
mod text_input;
use ffmpeg_sidecar::{download, paths};
use gpui::{
    App, Bounds, Context, ObjectFit, Render, RenderImage, SharedString, Window, WindowBounds,
    WindowOptions, div, img, prelude::*, px, rgb,
};
use gpui_platform::application;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const CONFIG_FILE: &str = "capture-config.json";
const PREVIEW_WIDTH: u32 = 1280;
const PREVIEW_HEIGHT: u32 = 720;
const PREVIEW_FPS: u32 = 30;
mod theme {
    // Semantic Fluent-inspired tokens: keep the palette in one place.
    pub const CANVAS: u32 = 0x0d1524;
    pub const SURFACE: u32 = 0x142238;
    pub const PREVIEW: u32 = 0x080f1c;
    pub const BORDER: u32 = 0x293d58;
    pub const BORDER_SUBTLE: u32 = 0x263953;
    pub const TEXT_PRIMARY: u32 = 0xe7eef8;
    pub const TEXT_ON_ACCENT: u32 = 0xffffff;
    pub const TEXT_BODY: u32 = 0xb8c9de;
    pub const TEXT_SECONDARY: u32 = 0x9aacc4;
    pub const TEXT_MUTED: u32 = 0x7187a4;
    pub const TEXT_STATUS: u32 = 0xc2d0e2;
    pub const ACCENT: u32 = 0x284665;
    pub const ACCENT_SUBTLE: u32 = 0x20354f;
    pub const ACCENT_ADD: u32 = 0x203f56;
    pub const ACCENT_TEAL: u32 = 0x2c727b;
    pub const CONTROL_MUTED: u32 = 0x26354a;
    pub const BRAND: u32 = 0x27476b;
    pub const READY_BADGE: u32 = 0x203950;
    pub const LIVE_BADGE: u32 = 0x1e4b55;
    pub const RECORD_BADGE: u32 = 0x612f3b;
    pub const PREVIEW_RECORD_BADGE: u32 = 0x623443;
    pub const RECORDING: u32 = 0xe45b67;
    pub const READY: u32 = 0x55ad94;
    pub const STOP: u32 = 0xb74353;
    pub const START: u32 = 0x27836f;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CameraMode {
    size: String,
    fps: String,
    format: String,
    compressed: bool,
}

impl CameraMode {
    fn label(&self) -> String {
        format!("{} · {} fps · {}", self.size, self.fps, self.format)
    }
}

fn camera_modes(ffmpeg: PathBuf, device: &str) -> Result<Vec<CameraMode>, String> {
    let output = Command::new(ffmpeg)
        .args(["-hide_banner", "-list_options", "true", "-f", "dshow", "-i"])
        .arg(format!("video={device}"))
        .output()
        .map_err(|error| error.to_string())?;
    // DirectShow lists capabilities on stderr and then exits without opening an output.
    let mut modes = Vec::new();
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let Some((format, compressed)) = fields.iter().find_map(|field| {
            field
                .strip_prefix("pixel_format=")
                .map(|name| (name, false))
                .or_else(|| field.strip_prefix("vcodec=").map(|name| (name, true)))
        }) else {
            continue;
        };
        for pair in fields.windows(2) {
            let (Some(size), Some(fps)) =
                (pair[0].strip_prefix("s="), pair[1].strip_prefix("fps="))
            else {
                continue;
            };
            let mode = CameraMode {
                size: size.into(),
                fps: fps.into(),
                format: format.into(),
                compressed,
            };
            if !modes.contains(&mode) {
                modes.push(mode);
            }
        }
    }
    if modes.is_empty() {
        Err(format!(
            "No se pudieron consultar los modos de {device}. Comprueba que otra aplicación no esté usando la cámara."
        ))
    } else {
        Ok(modes)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CaptureTarget {
    Desktop,
    Window {
        title: String,
    },
    Region {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    Camera {
        device: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Overlay {
    Image {
        path: PathBuf,
        x: i32,
        y: i32,
    },
    Camera {
        device: String,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    Text {
        text: String,
        x: i32,
        y: i32,
        size: u32,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Scene {
    #[serde(default)]
    target: Option<CaptureTarget>,
    name: String,
    overlays: Vec<Overlay>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum OutputMode {
    Recording,
    Streaming,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    camera_modes: std::collections::BTreeMap<String, CameraMode>,
    output_dir: PathBuf,
    fps: u32,
    target: CaptureTarget,
    #[serde(default)]
    pc_audio_enabled: bool,
    audio_enabled: bool,
    audio_devices: Vec<String>,
    audio_muted: bool,
    audio_gain: f32,
    video_filter: Option<String>,
    audio_filter: Option<String>,
    #[serde(default)]
    layout: LayoutSettings,
    stream_url: String,
    video_bitrate: String,
    recording_format: String,
    output_mode: OutputMode,
    scenes: Vec<Scene>,
    active_scene: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            camera_modes: Default::default(),
            output_dir: PathBuf::from("recordings"),
            fps: 30,
            target: CaptureTarget::Desktop,
            pc_audio_enabled: false,
            audio_enabled: false,
            audio_devices: vec![],
            audio_muted: false,
            audio_gain: 1.0,
            video_filter: None,
            audio_filter: None,
            layout: LayoutSettings::default(),
            stream_url: "rtmp://YOUR_SERVER/live/STREAM_KEY".into(),
            video_bitrate: "4500k".into(),
            recording_format: "mkv".into(),
            output_mode: OutputMode::Recording,
            scenes: vec![Scene {
                target: None,
                name: "Escena 1".into(),
                overlays: vec![],
            }],
            active_scene: 0,
        }
    }
}

impl Settings {
    fn load() -> Self {
        match fs::read_to_string(CONFIG_FILE) {
            Ok(json) => serde_json::from_str(&json).unwrap_or_default(),
            Err(_) => {
                let settings = Self::default();
                let _ = settings.save();
                settings
            }
        }
    }

    fn active_target(&self) -> &CaptureTarget {
        self.scenes
            .get(self.active_scene)
            .and_then(|scene| scene.target.as_ref())
            .unwrap_or(&self.target)
    }

    fn save(&self) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(CONFIG_FILE, json).map_err(|e| e.to_string())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DeviceMenu {
    Camera,
    Microphone,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct LayoutSettings {
    sidebar_width: f32,
    panel_heights: [f32; 5],
}
impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            sidebar_width: 360.,
            panel_heights: [165., 330., 280., 250., 290.],
        }
    }
}

struct ResizePanel {
    index: Option<usize>,
    origin: gpui::Point<gpui::Pixels>,
    initial: f32,
}
struct CaptureApp {
    resize: Option<ResizePanel>,
    stream_server: gpui::Entity<text_input::TextInput>,
    stream_key: gpui::Entity<text_input::TextInput>,
    settings: Settings,
    devices: DiscoveredDevices,
    screens: Vec<CaptureTarget>,
    quality_menu: Option<(String, Vec<CameraMode>)>,
    probing_camera: bool,
    show_screens: bool,
    device_menu: Option<DeviceMenu>,
    selected_camera: usize,
    selected_audio: usize,
    recorder: Option<Child>,
    status: SharedString,
    output: SharedString,
    ffmpeg_path: Option<PathBuf>,
    preview_task: Option<gpui::Task<()>>,
    preview_process: Option<Child>,
    preview_cancel: Option<Arc<AtomicBool>>,
    preview_image: Option<Arc<RenderImage>>,
}

#[derive(Default)]
struct DiscoveredDevices {
    cameras: Vec<String>,
    audio: Vec<String>,
}

impl CaptureApp {
    fn save_stream(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Detén la captura para modificar la emisión".into();
            cx.notify();
            return;
        }
        let server = self.stream_server.read(cx).content.trim().to_owned();
        let key = self.stream_key.read(cx).content.trim().to_owned();
        if !(server.starts_with("rtmp://") || server.starts_with("rtmps://"))
            || server
                .split("://")
                .nth(1)
                .is_none_or(|host| host.split('/').next().unwrap_or("").is_empty())
            || server.chars().any(char::is_whitespace)
            || key.chars().any(char::is_whitespace)
            || server.contains("YOUR_SERVER")
            || key.contains("STREAM_KEY")
        {
            self.status = "Introduce un servidor RTMP o RTMPS válido y tu clave de emisión".into();
        } else {
            self.settings.stream_url = if key.is_empty() {
                server
            } else {
                format!("{}/{key}", server.trim_end_matches('/'))
            };
            self.status = match self.settings.save() {
                Ok(()) => "Configuración de emisión guardada".into(),
                Err(error) => format!("No se pudo guardar: {error}").into(),
            };
        }
        cx.notify();
    }

    fn sized_panel(
        &self,
        index: usize,
        content: gpui::Div,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(("sized-panel", index))
            .h(px(self.settings.layout.panel_heights[index]))
            .min_h(px(100.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(("panel-scroll", index))
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .child(content),
            )
            .child(
                div()
                    .h(px(8.))
                    .flex_shrink_0()
                    .bg(rgb(theme::BORDER))
                    .cursor(gpui::CursorStyle::ResizeUpDown)
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            this.resize = Some(ResizePanel {
                                index: Some(index),
                                origin: event.position,
                                initial: this.settings.layout.panel_heights[index],
                            });
                            cx.stop_propagation();
                        }),
                    ),
            )
    }
    fn prepare_ffmpeg(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.status = "Comprobando FFmpeg; la primera descarga necesita Internet...".into();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { resolve_or_download_ffmpeg() })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(path) => {
                        this.status = format!("FFmpeg listo: {}", path.display()).into();
                        this.ffmpeg_path = Some(path);
                        this.start_preview(cx);
                    }
                    Err(error) => {
                        this.status = format!("No se pudo preparar FFmpeg: {error}").into();
                    }
                }
                cx.notify();
            });
        });
        task.detach();
        cx.notify();
    }

    fn start_preview(&mut self, cx: &mut Context<Self>) {
        if self.probing_camera || self.recorder.is_some() || self.preview_process.is_some() {
            return;
        }
        let Some(ffmpeg) = self.ffmpeg_path.clone() else {
            return;
        };
        let mut preview_settings = self.settings.clone();
        preview_settings.fps = PREVIEW_FPS;
        preview_settings.audio_enabled = false;
        preview_settings.audio_devices.clear();
        preview_settings.output_mode = OutputMode::Recording;
        let args = match build_ffmpeg_args(&preview_settings, None, true, None) {
            Ok(args) => args,
            Err(error) => {
                self.status = format!("No se pudo preparar la previsualizacion: {error}").into();
                cx.notify();
                return;
            }
        };
        log_ffmpeg_command(&ffmpeg, &args, &self.settings.stream_url);
        match Command::new(ffmpeg)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(mut child) => {
                let Some(stdout) = child.stdout.take() else {
                    self.status = "FFmpeg no abrio la salida de previsualizacion".into();
                    cx.notify();
                    return;
                };
                let Some(stderr) = child.stderr.take() else {
                    self.status = "FFmpeg no abrio el registro de la previsualizacion".into();
                    cx.notify();
                    return;
                };
                let (sender, receiver) = async_channel::bounded(1);
                let cancelled = Arc::new(AtomicBool::new(false));
                let reader_cancelled = cancelled.clone();
                let diagnostics = Arc::new(Mutex::new(Vec::new()));
                let reader_diagnostics = diagnostics.clone();
                let secret = self.settings.stream_url.clone();
                std::thread::spawn(move || {
                    read_ffmpeg_log(stderr, reader_diagnostics, "vista previa", &secret)
                });
                std::thread::spawn(move || {
                    read_preview_frames(stdout, sender, Some(reader_cancelled), Some(diagnostics))
                });
                self.preview_process = Some(child);
                self.preview_cancel = Some(cancelled);
                self.status = "Previsualizacion en directo".into();
                self.consume_preview_frames(receiver, true, cx);
                cx.notify();
            }
            Err(error) => {
                self.status = format!("No se pudo iniciar la previsualizacion: {error}").into();
                cx.notify();
            }
        }
    }

    fn consume_preview_frames(
        &mut self,
        receiver: async_channel::Receiver<Result<Arc<RenderImage>, String>>,
        owns_preview_process: bool,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                match receiver.recv().await {
                    Ok(Ok(frame)) => {
                        if this
                            .update(cx, |this, cx| {
                                if let Some(previous) = this.preview_image.replace(frame) {
                                    cx.drop_image(previous, None);
                                }
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(Err(message)) => {
                        let _ = this.update(cx, |this, cx| {
                            this.status = message.into();
                            if owns_preview_process {
                                this.preview_process = None;
                            }
                            cx.notify();
                        });
                        break;
                    }
                    Err(_) => break,
                }
            }
        });
        self.preview_task = Some(task);
    }

    fn attach_recording_preview(
        &mut self,
        child: &mut Child,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let stdout = child
            .stdout
            .take()
            .ok_or("FFmpeg no abrio el monitor de previsualizacion")?;
        let (sender, receiver) = async_channel::bounded(1);
        std::thread::spawn(move || read_preview_frames(stdout, sender, None, None));
        self.consume_preview_frames(receiver, false, cx);
        Ok(())
    }

    fn stop_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(previous) = self.preview_image.take() {
            cx.drop_image(previous, None);
        }
        self.preview_task.take();
        if let Some(cancelled) = self.preview_cancel.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
        if let Some(mut child) = self.preview_process.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn detect_devices(&mut self, cx: &mut Context<Self>) {
        let worker = cx
            .background_executor()
            .spawn(async { enumerate_directshow_devices() });
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(devices) => {
                        let camera = this
                            .devices
                            .cameras
                            .get(this.selected_camera)
                            .map(String::as_str)
                            .or_else(|| match this.settings.active_target() {
                                CaptureTarget::Camera { device } => Some(device.as_str()),
                                _ => None,
                            });
                        this.selected_camera = devices
                            .cameras
                            .iter()
                            .position(|name| Some(name.as_str()) == camera)
                            .unwrap_or(0);
                        let audio = this
                            .devices
                            .audio
                            .get(this.selected_audio)
                            .or_else(|| this.settings.audio_devices.first());
                        this.selected_audio = devices
                            .audio
                            .iter()
                            .position(|name| Some(name) == audio)
                            .unwrap_or(0);
                        this.devices = devices;
                        this.quality_menu = None;
                    }
                    Err(error) => {
                        this.status = format!("Error al detectar dispositivos: {error}").into()
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn quality_device(&self) -> Option<&str> {
        self.devices
            .cameras
            .get(self.selected_camera)
            .map(String::as_str)
            .or_else(|| match self.settings.active_target() {
                CaptureTarget::Camera { device } => Some(device.as_str()),
                _ => None,
            })
    }

    fn choose_quality(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() || self.probing_camera {
            return;
        }
        if self.quality_menu.take().is_some() {
            cx.notify();
            return;
        }
        let Some(device) = self.quality_device().map(str::to_owned) else {
            self.status = "Detecta y selecciona una cámara primero".into();
            cx.notify();
            return;
        };
        let Some(ffmpeg) = self.ffmpeg_path.clone() else {
            return;
        };
        self.stop_preview(cx);
        self.probing_camera = true;
        self.status = format!("Consultando modos de {device}…").into();
        let worker = cx.background_executor().spawn(async move {
            let result = camera_modes(ffmpeg, &device);
            (device, result)
        });
        cx.spawn(async move |this, cx| {
            let (device, result) = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.probing_camera = false;
                this.start_preview(cx);
                if this.quality_device() == Some(device.as_str()) {
                    match result {
                        Ok(modes) => this.quality_menu = Some((device, modes)),
                        Err(error) => this.status = error.into(),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn add_camera_overlay(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Deten la captura para modificar la escena".into();
            cx.notify();
            return;
        }
        let Some(device) = self.devices.cameras.get(self.selected_camera).cloned() else {
            self.status = "Primero detecta las camaras conectadas".into();
            cx.notify();
            return;
        };
        if self.settings.scenes.is_empty() {
            self.settings.scenes.push(Scene {
                target: None,
                name: "Escena 1".into(),
                overlays: vec![],
            });
            self.settings.active_scene = 0;
        }
        let active_scene = self
            .settings
            .active_scene
            .min(self.settings.scenes.len() - 1);
        let scene = &mut self.settings.scenes[active_scene];
        if matches!(scene.target.as_ref().unwrap_or(&self.settings.target), CaptureTarget::Camera { device: existing } if existing == &device) || scene.overlays.iter().any(|overlay| matches!(overlay, Overlay::Camera { device: existing, .. } if existing == &device)) {
            self.status = "Esa camara ya esta añadida a la escena".into();
            cx.notify();
            return;
        }
        let camera_count = scene
            .overlays
            .iter()
            .filter(|overlay| matches!(overlay, Overlay::Camera { .. }))
            .count();
        scene.overlays.push(Overlay::Camera {
            device: device.clone(),
            x: 32 + ((camera_count % 3) as i32 * 500),
            y: 32 + ((camera_count / 3) as i32 * 290),
            width: 480,
            height: 270,
        });
        self.persist_and_notify(cx);
        self.status = format!("Camara añadida a la escena: {device}").into();
        cx.notify();
    }

    fn use_camera_as_source(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Deten la captura para cambiar la fuente".into();
            cx.notify();
            return;
        }
        let Some(device) = self.devices.cameras.get(self.selected_camera).cloned() else {
            self.status = "Primero detecta las camaras conectadas".into();
            cx.notify();
            return;
        };
        if let Some(scene) = self.settings.scenes.get_mut(self.settings.active_scene) {
            scene.overlays.retain(|overlay| !matches!(overlay, Overlay::Camera { device: name, .. } if name == &device));
            scene.target = Some(CaptureTarget::Camera { device });
        }
        self.persist_and_notify(cx);
    }

    fn select_screen(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Detén la captura para cambiar de pantalla".into();
        } else {
            self.screens = desktop_screens();
            self.show_screens = !self.show_screens;
            if self.screens.is_empty() {
                self.status = "No se encontraron pantallas".into();
            }
        }
        cx.notify();
    }
    fn add_audio_device(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Deten la captura para modificar las entradas de audio".into();
            cx.notify();
            return;
        }
        let Some(device) = self.devices.audio.get(self.selected_audio).cloned() else {
            self.status = "Primero detecta las entradas de audio".into();
            cx.notify();
            return;
        };
        if self.settings.audio_devices.contains(&device) {
            self.status = "Esa entrada ya esta añadida".into();
            cx.notify();
            return;
        }
        self.settings.audio_devices.push(device.clone());
        self.settings.audio_enabled = true;
        self.persist_and_notify(cx);
        self.status = format!("Entrada añadida: {device}").into();
        cx.notify();
    }

    fn remove_audio_device(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Deten la captura para modificar las entradas de audio".into();
            cx.notify();
            return;
        }
        let Some(device) = self.devices.audio.get(self.selected_audio) else {
            self.status = "No hay entrada seleccionada".into();
            cx.notify();
            return;
        };
        let Some(index) = self
            .settings
            .audio_devices
            .iter()
            .position(|added| added == device)
        else {
            self.status = "La entrada seleccionada no esta añadida".into();
            cx.notify();
            return;
        };
        let removed = self.settings.audio_devices.remove(index);
        self.settings.audio_enabled = !self.settings.audio_devices.is_empty();
        self.persist_and_notify(cx);
        self.status = format!("Entrada eliminada: {removed}").into();
        cx.notify();
    }

    fn start(&mut self, mode: OutputMode, cx: &mut Context<Self>) {
        if self.probing_camera {
            self.status = "Espera a que termine la consulta de la cámara".into();
            cx.notify();
            return;
        }
        self.quality_menu = None;
        if self.recorder.is_some() {
            return;
        }
        let Some(ffmpeg) = self.ffmpeg_path.clone() else {
            self.status = "FFmpeg aun se esta preparando; espera a que termine".into();
            cx.notify();
            return;
        };
        if let Err(error) = self.settings.save() {
            self.status = format!("No se pudo guardar la configuracion: {error}").into();
            cx.notify();
            return;
        }
        let output_dir = match std::path::absolute(&self.settings.output_dir) {
            Ok(path) => path,
            Err(error) => {
                self.status = format!("No se pudo resolver la carpeta de salida: {error}").into();
                cx.notify();
                return;
            }
        };
        if matches!(mode, OutputMode::Recording)
            && let Err(error) = fs::create_dir_all(&output_dir)
        {
            self.status = format!("No se pudo crear la carpeta de salida: {error}").into();
            cx.notify();
            return;
        }
        let mut settings = self.settings.clone();
        settings.output_mode = mode;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let output = output_dir.join(format!(
            "captura-{timestamp}.{}",
            self.settings.recording_format
        ));
        let loopback = if settings.pc_audio_enabled {
            match pc_audio::Loopback::open() {
                Ok(input) => Some(input),
                Err(error) => {
                    self.status = format!("Audio del PC: {error}").into();
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let args = match build_ffmpeg_args(
            &settings,
            Some(&output),
            false,
            loopback.as_ref().map(|input| input.url.as_str()),
        ) {
            Ok(args) => args,
            Err(error) => {
                self.status = error.into();
                self.start_preview(cx);
                cx.notify();
                return;
            }
        };

        self.stop_preview(cx);
        log_ffmpeg_command(&ffmpeg, &args, &self.settings.stream_url);
        match Command::new(ffmpeg)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(mut child) => {
                if let Err(error) = self.attach_recording_preview(&mut child, cx) {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.status = error.into();
                    self.start_preview(cx);
                    cx.notify();
                    return;
                }
                self.settings.output_mode = mode;
                self.output = match mode {
                    OutputMode::Recording => output.display().to_string().into(),
                    OutputMode::Streaming => "Servidor de emisión".into(),
                };
                self.status = match self.settings.output_mode {
                    OutputMode::Recording => "Grabando".into(),
                    OutputMode::Streaming => "Emitiendo en directo".into(),
                };
                let log = Arc::new(Mutex::new(Vec::new()));
                if let Some(stderr) = child.stderr.take() {
                    let buffer = log.clone();
                    let secret = self.settings.stream_url.clone();
                    std::thread::spawn(move || read_ffmpeg_log(stderr, buffer, "captura", &secret));
                }
                self.recorder = Some(child);
                cx.spawn(async move |this, cx| {
                    let mut capture_error = None;
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(100))
                            .await;
                        let audio_error = loopback
                            .as_ref()
                            .and_then(|input| input.error.try_recv().ok());
                        let finished = this
                            .update(cx, |this, cx| {
                                let Some(child) = this.recorder.as_mut() else {
                                    return true;
                                };
                                let result = match child.try_wait() {
                                    Ok(None) => {
                                        // stop() takes stdin when the user requests shutdown.
                                        // A reset of the audio socket during that shutdown is expected.
                                        if child.stdin.is_some() {
                                            if let Some(error) = audio_error {
                                                if let Some(mut stdin) = child.stdin.take() {
                                                    let _ = stdin.write_all(b"q\n");
                                                }
                                                let message =
                                                    format!("Audio del PC interrumpido: {error}");
                                                eprintln!("[captura] {message}");
                                                this.status = message.clone().into();
                                                capture_error = Some(message);
                                                cx.notify();
                                            }
                                        }
                                        return false;
                                    }
                                    Ok(Some(status)) if status.success() => {
                                        capture_error.take().unwrap_or_else(|| {
                                            format!("Captura finalizada: {}", this.output)
                                        })
                                    }
                                    Ok(Some(status)) => {
                                        let log = log.lock().unwrap();
                                        let diagnostic = String::from_utf8_lossy(&log);
                                        let detail = diagnostic
                                            .lines()
                                            .find(|line| {
                                                let line = line.to_ascii_lowercase();
                                                line.contains("error")
                                                    || line.contains("invalid")
                                                    || line.contains("failed")
                                                    || line.contains("could not")
                                            })
                                            .unwrap_or("sin detalles");
                                        let detail = if this.settings.stream_url.is_empty() {
                                            detail.to_owned()
                                        } else {
                                            detail.replace(&this.settings.stream_url, "[servidor]")
                                        };
                                        let audio = capture_error.as_deref().unwrap_or("");
                                        format!("Error de FFmpeg ({status}): {detail} {audio}")
                                    }
                                    Err(error) => format!("Error al comprobar FFmpeg: {error}"),
                                };
                                eprintln!("[captura] {result}");
                                this.recorder = None;
                                this.preview_task.take();
                                this.start_preview(cx);
                                this.status = result.into();
                                cx.notify();
                                true
                            })
                            .unwrap_or(true);
                        if finished {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => {
                self.start_preview(cx);
                self.status = format!("No se pudo iniciar FFmpeg: {error}").into();
            }
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(child) = self.recorder.as_mut() else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            if stdin.write_all(b"q\n").is_err() {
                let _ = child.kill();
            }
        }
        self.status = "Finalizando captura…".into();
        cx.notify();
    }

    fn cycle_scene(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "El cambio de escena se aplica al iniciar la siguiente captura".into();
            cx.notify();
            return;
        }
        if !self.settings.scenes.is_empty() {
            self.settings.active_scene =
                (self.settings.active_scene + 1) % self.settings.scenes.len();
        }
        self.persist_and_notify(cx);
    }

    fn new_scene(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Deten la captura para añadir una escena".into();
            cx.notify();
            return;
        }
        let next = self.settings.scenes.len() + 1;
        self.settings.scenes.push(Scene {
            target: Some(CaptureTarget::Desktop),
            name: format!("Escena {next}"),
            overlays: vec![],
        });
        self.settings.active_scene = self.settings.scenes.len() - 1;
        self.persist_and_notify(cx);
    }

    fn remove_camera_from_scene(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Deten la captura para modificar la escena".into();
            cx.notify();
            return;
        }
        let Some(device) = self.devices.cameras.get(self.selected_camera).cloned() else {
            self.status = "Selecciona una camara para quitarla".into();
            cx.notify();
            return;
        };
        let Some(scene) = self.settings.scenes.get_mut(self.settings.active_scene) else {
            self.status = "No hay ninguna escena activa".into();
            cx.notify();
            return;
        };
        let Some(index) = scene.overlays.iter().position(
            |overlay| matches!(overlay, Overlay::Camera { device: added, .. } if added == &device),
        ) else {
            self.status = "La camara seleccionada no esta en esta escena".into();
            cx.notify();
            return;
        };
        scene.overlays.remove(index);
        self.persist_and_notify(cx);
        self.status = format!("Camara quitada de la escena: {device}").into();
        cx.notify();
    }

    fn toggle_audio(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Deten la captura para cambiar el audio".into();
            cx.notify();
            return;
        }
        self.settings.audio_enabled = !self.settings.audio_enabled;
        self.persist_and_notify(cx);
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "El mute se aplica al iniciar la siguiente captura".into();
            cx.notify();
            return;
        }
        self.settings.audio_muted = !self.settings.audio_muted;
        self.persist_and_notify(cx);
    }

    fn adjust_gain(&mut self, delta: f32, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "El volumen se aplica al iniciar la siguiente captura".into();
            cx.notify();
            return;
        }
        self.settings.audio_gain = (self.settings.audio_gain + delta).clamp(0.0, 2.0);
        self.persist_and_notify(cx);
    }

    fn persist_and_notify(&mut self, cx: &mut Context<Self>) {
        self.status = match self.settings.save() {
            Ok(()) => "Ajustes guardados".into(),
            Err(error) => format!("Error al guardar ajustes: {error}").into(),
        };
        if self.recorder.is_none() && self.ffmpeg_path.is_some() {
            self.stop_preview(cx);
            self.start_preview(cx);
        }
        cx.notify();
    }
}

fn resolve_or_download_ffmpeg() -> Result<PathBuf, String> {
    let app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("RustCapture")
        .join("ffmpeg");
    let app_data_binary = app_data.join(if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    });
    if app_data_binary.is_file() {
        return Ok(app_data_binary);
    }

    let existing = paths::ffmpeg_path();
    if existing.is_file() {
        return Ok(existing);
    }

    fs::create_dir_all(&app_data)
        .map_err(|error| format!("no se pudo crear {}: {error}", app_data.display()))?;
    let url = download::ffmpeg_download_url().map_err(|error| error.to_string())?;
    let archive = download::download_ffmpeg_package_with_progress(&url, &app_data, |_| {})
        .map_err(|error| format!("fallo la descarga: {error}"))?;
    download::unpack_ffmpeg_without_extras(&archive, &app_data)
        .map_err(|error| format!("fallo al extraer FFmpeg: {error}"))?;
    if !app_data_binary.is_file() {
        return Err(format!(
            "no se encontro ffmpeg.exe en {}",
            app_data.display()
        ));
    }
    Ok(app_data_binary)
}

fn add_camera_input(args: &mut Vec<String>, settings: &Settings, device: &str) {
    args.extend(["-f".into(), "dshow".into()]);
    if let Some(mode) = settings.camera_modes.get(device) {
        let format_option = if mode.compressed {
            "-vcodec"
        } else {
            "-pixel_format"
        };
        args.extend([
            format_option.into(),
            mode.format.clone(),
            "-video_size".into(),
            mode.size.clone(),
            "-framerate".into(),
            mode.fps.clone(),
        ]);
    }
    args.extend(["-i".into(), format!("video={device}")]);
}
fn build_ffmpeg_args(
    settings: &Settings,
    output: Option<&Path>,
    preview_only: bool,
    pc_audio_url: Option<&str>,
) -> Result<Vec<String>, String> {
    if settings.scenes.is_empty() {
        return Err("Crea al menos una escena en capture-config.json".into());
    }
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "info".into(),
        "-nostats".into(),
        "-y".into(),
    ];
    if !preview_only {
        let format = settings.recording_format.to_ascii_lowercase();
        if !matches!(format.as_str(), "mkv" | "mp4" | "mov") {
            return Err("recording_format debe ser mkv, mp4 o mov".into());
        }
    }
    match settings.active_target() {
        CaptureTarget::Desktop => args.extend([
            "-f".into(),
            "gdigrab".into(),
            "-framerate".into(),
            settings.fps.to_string(),
            "-i".into(),
            "desktop".into(),
        ]),
        CaptureTarget::Window { title } => args.extend([
            "-f".into(),
            "gdigrab".into(),
            "-framerate".into(),
            settings.fps.to_string(),
            "-i".into(),
            format!("title={title}"),
        ]),
        CaptureTarget::Region {
            x,
            y,
            width,
            height,
        } => args.extend([
            "-f".into(),
            "gdigrab".into(),
            "-framerate".into(),
            settings.fps.to_string(),
            "-offset_x".into(),
            x.to_string(),
            "-offset_y".into(),
            y.to_string(),
            "-video_size".into(),
            format!("{width}x{height}"),
            "-i".into(),
            "desktop".into(),
        ]),
        CaptureTarget::Camera { device } => add_camera_input(&mut args, settings, device),
    }

    let mut next_input = 1usize;
    let mut audio_indices = Vec::new();
    if let Some(url) = pc_audio_url {
        // The WAV header already describes the live audio stream. Avoid the
        // default multi-second probe while the desktop input is accumulating frames.
        args.extend(
            [
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-f",
                "wav",
                "-i",
                url,
            ]
            .map(str::to_owned),
        );
        audio_indices.push(next_input);
        next_input += 1;
    }
    if settings.audio_enabled && !preview_only {
        for device in &settings.audio_devices {
            args.extend([
                "-f".into(),
                "dshow".into(),
                "-i".into(),
                format!("audio={device}"),
            ]);
            audio_indices.push(next_input);
            next_input += 1;
        }
    }

    let scene = settings
        .scenes
        .get(settings.active_scene)
        .unwrap_or(&settings.scenes[0]);
    let mut filters = Vec::new();
    let mut current = "0:v".to_string();
    for overlay in &scene.overlays {
        match overlay {
            Overlay::Image { path, x, y } => {
                args.extend([
                    "-loop".into(),
                    "1".into(),
                    "-i".into(),
                    path.to_string_lossy().to_string(),
                ]);
                let label = format!("v{}", filters.len());
                filters.push(format!(
                    "[{current}][{next_input}:v]overlay={x}:{y}[{label}]"
                ));
                current = label;
                next_input += 1;
            }
            Overlay::Camera {
                device,
                x,
                y,
                width,
                height,
            } => {
                add_camera_input(&mut args, settings, device);
                let camera_label = format!("camera{}", filters.len());
                filters.push(format!(
                    "[{next_input}:v]scale={width}:{height}[{camera_label}]"
                ));
                let label = format!("v{}", filters.len());
                filters.push(format!(
                    "[{current}][{camera_label}]overlay={x}:{y}[{label}]"
                ));
                current = label;
                next_input += 1;
            }
            Overlay::Text { text, x, y, size } => {
                let safe_text = escape_filter_text(text);
                let label = format!("v{}", filters.len());
                filters.push(format!("[{current}]drawtext=text='{safe_text}':x={x}:y={y}:fontsize={size}:fontcolor=white:borderw=2[{label}]"));
                current = label;
            }
        }
    }
    if let Some(filter) = &settings.video_filter {
        let label = format!("v{}", filters.len());
        filters.push(format!("[{current}]{filter}[{label}]"));
        current = label;
    }
    let record_video_map = if preview_only {
        filters.push(format!(
            "[{current}]fps={PREVIEW_FPS},scale={PREVIEW_WIDTH}:{PREVIEW_HEIGHT}:force_original_aspect_ratio=decrease,pad={PREVIEW_WIDTH}:{PREVIEW_HEIGHT}:(ow-iw)/2:(oh-ih)/2,format=bgra[preview_v]"
        ));
        None
    } else {
        filters.push(format!("[{current}]split=2[record_v][preview_source]"));
        filters.push(format!(
            "[preview_source]fps={PREVIEW_FPS},scale={PREVIEW_WIDTH}:{PREVIEW_HEIGHT}:force_original_aspect_ratio=decrease,pad={PREVIEW_WIDTH}:{PREVIEW_HEIGHT}:(ow-iw)/2:(oh-ih)/2,format=bgra[preview_v]"
        ));
        Some("[record_v]".to_string())
    };

    let mut audio_map: Option<String> = None;
    let mut audio_filter: Option<String> = None;
    if !audio_indices.is_empty() {
        let mut audio_filters = Vec::new();
        if settings.audio_muted {
            audio_filters.push("volume=0".to_string());
        } else if (settings.audio_gain - 1.0).abs() > f32::EPSILON {
            audio_filters.push(format!("volume={}", settings.audio_gain));
        }
        if let Some(filter) = &settings.audio_filter {
            audio_filters.push(filter.clone());
        }
        if audio_indices.len() == 1 {
            audio_map = Some(format!("{}:a:0", audio_indices[0]));
            if !audio_filters.is_empty() {
                audio_filter = Some(audio_filters.join(","));
            }
        } else {
            let inputs = audio_indices
                .iter()
                .map(|index| format!("[{index}:a:0]"))
                .collect::<String>();
            let mixed_label = "amix_out";
            filters.push(format!(
                "{inputs}amix=inputs={}:duration=longest[{mixed_label}]",
                audio_indices.len()
            ));
            if audio_filters.is_empty() {
                audio_map = Some(format!("[{mixed_label}]"));
            } else {
                filters.push(format!(
                    "[{mixed_label}]{}[audio_out]",
                    audio_filters.join(",")
                ));
                audio_map = Some("[audio_out]".into());
            }
        }
    }

    args.extend(["-filter_complex".into(), filters.join(";").into()]);
    args.extend([
        "-map".into(),
        "[preview_v]".into(),
        "-an".into(),
        "-fps_mode".into(),
        "passthrough".into(),
        "-pix_fmt".into(),
        "bgra".into(),
        "-f".into(),
        "rawvideo".into(),
    ]);
    args.push("pipe:1".into());

    if !preview_only {
        args.extend(["-map".into(), record_video_map.unwrap()]);
        if let Some(audio_map) = audio_map {
            args.extend(["-map".into(), audio_map]);
            if let Some(audio_filter) = audio_filter {
                args.extend(["-af".into(), audio_filter]);
            }
            args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "160k".into()]);
        } else {
            args.push("-an".into());
        }

        args.extend([
            "-c:v".into(),
            "libx264".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-preset".into(),
            "veryfast".into(),
            "-tune".into(),
            "zerolatency".into(),
            "-b:v".into(),
            settings.video_bitrate.clone(),
        ]);
        match settings.output_mode {
            OutputMode::Recording => args.push(
                output
                    .ok_or("Falta la ruta del archivo de grabacion")?
                    .display()
                    .to_string(),
            ),
            OutputMode::Streaming => {
                if settings.stream_url.contains("YOUR_SERVER")
                    || settings.stream_url.contains("STREAM_KEY")
                {
                    return Err(
                        "Guarda el servidor y la clave en el panel Emisión antes de emitir".into(),
                    );
                }
                args.extend(["-f".into(), "flv".into(), settings.stream_url.clone()]);
            }
        }
    }
    Ok(args)
}

fn escape_filter_text(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace(':', "\\:")
        .replace('\'', "\\'")
        .replace('%', "\\%")
}

fn read_preview_frames(
    mut stdout: std::process::ChildStdout,
    sender: async_channel::Sender<Result<Arc<RenderImage>, String>>,
    cancelled: Option<Arc<AtomicBool>>,
    diagnostics: Option<Arc<Mutex<Vec<u8>>>>,
) {
    let frame_len = (PREVIEW_WIDTH * PREVIEW_HEIGHT * 4) as usize;
    loop {
        let mut pixels = vec![0; frame_len];
        if let Err(error) = stdout.read_exact(&mut pixels) {
            if error.kind() == std::io::ErrorKind::UnexpectedEof
                && cancelled
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::Relaxed))
            {
                break;
            }
            let detail = diagnostics
                .as_ref()
                .and_then(|buffer| buffer.lock().ok())
                .map(|buffer| String::from_utf8_lossy(&buffer).trim().to_string())
                .filter(|text| !text.is_empty());
            let message = if error.kind() == std::io::ErrorKind::UnexpectedEof {
                "FFmpeg ha cerrado la previsualizacion".to_string()
            } else {
                format!("Error leyendo la previsualizacion: {error}")
            };
            let message = detail.map_or(message.clone(), |detail| format!("{message}: {detail}"));
            let _ = sender.send_blocking(Err(message));
            break;
        }
        let Some(image) = image::RgbaImage::from_raw(PREVIEW_WIDTH, PREVIEW_HEIGHT, pixels) else {
            let _ = sender.send_blocking(Err("FFmpeg envio un fotograma invalido".into()));
            break;
        };
        let frame = Arc::new(RenderImage::new(vec![image::Frame::new(image)]));
        match sender.try_send(Ok(frame)) {
            Ok(()) | Err(async_channel::TrySendError::Full(_)) => {}
            Err(async_channel::TrySendError::Closed(_)) => break,
        }
    }
}

fn redact_ffmpeg_log(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_owned()
    } else {
        text.replace(secret, "[servidor]")
    }
}

fn log_ffmpeg_command(ffmpeg: &Path, args: &[String], secret: &str) {
    // Debug quoting preserves argument boundaries, including device names with spaces.
    let command = format!("{:?} {:?}", ffmpeg, args);
    eprintln!("[FFmpeg] {}", redact_ffmpeg_log(&command, secret));
}

fn read_ffmpeg_log(
    stderr: std::process::ChildStderr,
    diagnostics: Arc<Mutex<Vec<u8>>>,
    source: &str,
    secret: &str,
) {
    for line in BufReader::new(stderr).split(b'\n') {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                eprintln!("[FFmpeg/{source}] Error leyendo el registro: {error}");
                break;
            }
        };
        let line = redact_ffmpeg_log(&String::from_utf8_lossy(&line), secret);
        eprintln!("[FFmpeg/{source}] {line}");
        if let Ok(mut log) = diagnostics.lock() {
            log.extend_from_slice(line.as_bytes());
            log.push(b'\n');
            // Keep the most recent diagnostics, not only the startup banner.
            let excess = log.len().saturating_sub(64 * 1024);
            if excess > 0 {
                log.drain(..excess);
            }
        }
    }
}
#[cfg(windows)]
fn enumerate_directshow_devices() -> Result<DiscoveredDevices, String> {
    use windows::{
        Win32::{
            Media::DirectShow::ICreateDevEnum,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
        },
        core::GUID,
    };

    // Same Windows DirectShow categories used by capture software such as OBS.
    const VIDEO_INPUT_CATEGORY: GUID = GUID::from_u128(0x860bb310_5d01_11d0_bd3b_00a0c911ce86);
    const AUDIO_INPUT_CATEGORY: GUID = GUID::from_u128(0x33d9a762_90c8_11d0_bd43_00a0c911ce86);
    const SYSTEM_DEVICE_ENUM: GUID = GUID::from_u128(0x62be5d10_60eb_11d0_bd3b_00a0c911ce86);

    struct ComApartment;
    impl Drop for ComApartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .map_err(|error| error.to_string())?;
    let _apartment = ComApartment;

    let enumerator: ICreateDevEnum =
        unsafe { CoCreateInstance(&SYSTEM_DEVICE_ENUM, None, CLSCTX_INPROC_SERVER) }
            .map_err(|error| error.to_string())?;

    fn enumerate_category(
        enumerator: &ICreateDevEnum,
        category: &GUID,
    ) -> Result<Vec<String>, String> {
        use windows::{
            Win32::System::Com::{IEnumMoniker, IErrorLog, IMoniker},
            Win32::System::{
                Com::StructuredStorage::IPropertyBag,
                Variant::{VARIANT, VT_BSTR, VariantClear},
            },
            core::w,
        };

        let mut monikers: Option<IEnumMoniker> = None;
        unsafe { enumerator.CreateClassEnumerator(category, &mut monikers, 0) }
            .map_err(|error| error.to_string())?;
        let Some(monikers) = monikers else {
            return Ok(Vec::new());
        };

        let mut names = Vec::new();
        loop {
            let mut item: [Option<IMoniker>; 1] = [None];
            let mut fetched = 0;
            let result = unsafe { monikers.Next(&mut item, Some(&mut fetched)) };
            if fetched == 0 {
                break;
            }
            result.ok().map_err(|error| error.to_string())?;
            let Some(moniker) = item.into_iter().next().flatten() else {
                continue;
            };
            let bag: IPropertyBag =
                unsafe { moniker.BindToStorage(None, None) }.map_err(|error| error.to_string())?;
            let mut value = VARIANT::default();
            let read_result =
                unsafe { bag.Read(w!("FriendlyName"), &mut value, None::<&IErrorLog>) };
            if read_result.is_ok() {
                let variant = unsafe { &*value.Anonymous.Anonymous };
                if variant.vt == VT_BSTR {
                    let bstr = unsafe { &*variant.Anonymous.bstrVal };
                    if let Ok(name) = String::try_from(bstr) {
                        if !name.trim().is_empty() && !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
            }
            let _ = unsafe { VariantClear(&mut value) };
        }
        Ok(names)
    }

    let cameras = enumerate_category(&enumerator, &VIDEO_INPUT_CATEGORY)?;
    let audio = enumerate_category(&enumerator, &AUDIO_INPUT_CATEGORY)?;
    Ok(DiscoveredDevices { cameras, audio })
}

#[cfg(not(windows))]
fn enumerate_directshow_devices() -> Result<DiscoveredDevices, String> {
    Err("la enumeracion DirectShow solo esta disponible en Windows".into())
}

#[cfg(windows)]
fn desktop_screens() -> Vec<CaptureTarget> {
    use windows::{Win32::Graphics::Gdi::*, core::PCWSTR};
    let mut screens = Vec::new();
    for index in 0.. {
        let mut device = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe { EnumDisplayDevicesW(None, index, &mut device, 0) }.as_bool() {
            break;
        }
        if !device
            .StateFlags
            .contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP)
        {
            continue;
        }
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if unsafe {
            EnumDisplaySettingsW(
                PCWSTR(device.DeviceName.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
        }
        .as_bool()
        {
            let origin = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
            screens.push(CaptureTarget::Region {
                x: origin.x,
                y: origin.y,
                width: mode.dmPelsWidth,
                height: mode.dmPelsHeight,
            });
        }
    }
    screens
}

#[cfg(not(windows))]
fn desktop_screens() -> Vec<CaptureTarget> {
    vec![]
}
impl Render for CaptureApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.recorder.is_some();
        let streaming = matches!(self.settings.output_mode, OutputMode::Streaming);
        let mode = if streaming { "Emisión" } else { "Grabación" };
        let target = match self.settings.active_target() {
            CaptureTarget::Desktop => "Escritorio completo".to_string(),
            CaptureTarget::Window { title } => format!("Ventana: {title}"),
            CaptureTarget::Region {
                x,
                y,
                width,
                height,
            } => {
                format!("Región: {x},{y} · {width}×{height}")
            }
            CaptureTarget::Camera { device } => format!("Cámara: {device}"),
        };
        let camera_name = self
            .devices
            .cameras
            .get(self.selected_camera)
            .cloned()
            .unwrap_or_else(|| "Sin seleccionar".into());
        let audio_device_name = self
            .devices
            .audio
            .get(self.selected_audio)
            .cloned()
            .unwrap_or_else(|| "Sin seleccionar".into());
        let scene_name = self
            .settings
            .scenes
            .get(self.settings.active_scene)
            .map(|scene| scene.name.clone())
            .unwrap_or_else(|| "Sin escenas".into());
        let status = self.status.clone();
        let output = self.output.clone();
        let preview_frame = self.preview_image.clone();

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .pb_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(theme::BRAND))
                            .text_sm()
                            .font_weight(700.0.into())
                            .child("RC"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(700.0.into())
                                    .child("Rust Capture"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child("Estudio de grabación"),
                            ),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(if running {
                        rgb(theme::RECORD_BADGE)
                    } else {
                        rgb(theme::READY_BADGE)
                    })
                    .text_sm()
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child(if running {
                        if streaming { "Emitiendo" } else { "Grabando" }
                    } else {
                        "Sin captura activa"
                    }),
            );

        let preview_content = if let Some(frame) = preview_frame {
            img(frame)
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(rgb(theme::TEXT_SECONDARY))
                .child("Esperando imagen de la fuente")
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child("Comprueba la fuente y el estado de FFmpeg"),
                )
                .into_any_element()
        };

        let preview = panel()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb_3()
                    .child(section_title("Vista previa"))
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_full()
                            .bg(if running {
                                rgb(theme::PREVIEW_RECORD_BADGE)
                            } else {
                                rgb(theme::LIVE_BADGE)
                            })
                            .text_xs()
                            .child(if running { mode } else { "Vista previa activa" }),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .rounded_md()
                    .bg(rgb(theme::PREVIEW))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(preview_content),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::TEXT_BODY))
                            .child(format!("{scene_name} · {target}")),
                    )
                    .child(
                        button("Actualizar vista previa", rgb(theme::ACCENT)).on_click(
                            cx.listener(|this, _, _, cx| {
                                if this.recorder.is_none() {
                                    this.stop_preview(cx);
                                    this.start_preview(cx);
                                }
                            }),
                        ),
                    ),
            );

        let scene_panel = panel()
            .child(section_title("Escena"))
            .child(
                div()
                    .pt_2()
                    .text_lg()
                    .font_weight(600.0.into())
                    .child(scene_name),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .pt_3()
                    .child(
                        button("Cambiar escena", rgb(theme::ACCENT))
                            .on_click(cx.listener(|this, _, _, cx| this.cycle_scene(cx))),
                    )
                    .child(
                        button("Nueva escena", rgb(theme::ACCENT_SUBTLE))
                            .on_click(cx.listener(|this, _, _, cx| this.new_scene(cx))),
                    ),
            );

        let sources_panel = panel()
            .child(section_title("Fuentes"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .pt_3()
                    .child(
                        button("Elegir pantalla", rgb(theme::ACCENT))
                            .on_click(cx.listener(|this, _, _, cx| this.select_screen(cx))),
                    )
                    .child(
                        button("Usar cámara", rgb(theme::ACCENT))
                            .on_click(cx.listener(|this, _, _, cx| this.use_camera_as_source(cx))),
                    ),
            )
            .when(!running, |panel| {
                let Some(device) = self.quality_device() else {
                    return panel;
                };
                let current = self
                    .settings
                    .camera_modes
                    .get(device)
                    .map(CameraMode::label)
                    .unwrap_or_else(|| "Automática".into());
                let panel = panel
                    .child(div().pt_2().text_xs().child(format!("{device}: {current}")))
                    .child(
                        button("Elegir calidad", rgb(theme::ACCENT))
                            .on_click(cx.listener(|this, _, _, cx| this.choose_quality(cx))),
                    );
                let Some((owner, modes)) = &self.quality_menu else {
                    return panel;
                };
                if owner != device {
                    return panel;
                }
                let mut options = div().flex().flex_col().gap_1();
                for (index, mode) in std::iter::once(None)
                    .chain(modes.iter().cloned().map(Some))
                    .enumerate()
                {
                    let device = owner.clone();
                    let label = mode
                        .as_ref()
                        .map(CameraMode::label)
                        .unwrap_or_else(|| "Automática".into());
                    options = options.child(
                        div()
                            .id(("quality", index))
                            .p_2()
                            .bg(rgb(theme::ACCENT))
                            .cursor_pointer()
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(mode) = &mode {
                                    this.settings
                                        .camera_modes
                                        .insert(device.clone(), mode.clone());
                                } else {
                                    this.settings.camera_modes.remove(&device);
                                }
                                this.quality_menu = None;
                                this.persist_and_notify(cx);
                            })),
                    );
                }
                panel.child(options)
            })
            .when(self.show_screens, |panel| {
                let mut choices = div().flex().flex_col().gap_1().pt_2();
                for (index, screen) in self.screens.iter().cloned().enumerate() {
                    let CaptureTarget::Region {
                        x,
                        y,
                        width,
                        height,
                    } = screen
                    else {
                        continue;
                    };
                    choices = choices.child(
                        div()
                            .id(("screen", index))
                            .cursor_pointer()
                            .bg(rgb(theme::ACCENT))
                            .p_2()
                            .child(format!(
                                "Pantalla {} · {width}×{height} ({x}, {y})",
                                index + 1
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.recorder.is_none() {
                                    if let Some(scene) =
                                        this.settings.scenes.get_mut(this.settings.active_scene)
                                    {
                                        scene.target = Some(screen.clone());
                                    }
                                    this.show_screens = false;
                                    this.persist_and_notify(cx);
                                }
                            })),
                    );
                }
                panel.child(choices)
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .pt_2()
                    .child(
                        button("Añadir cámara", rgb(theme::ACCENT_ADD))
                            .on_click(cx.listener(|this, _, _, cx| this.add_camera_overlay(cx))),
                    )
                    .child(
                        button("Quitar cámara", rgb(theme::CONTROL_MUTED)).on_click(
                            cx.listener(|this, _, _, cx| this.remove_camera_from_scene(cx)),
                        ),
                    ),
            )
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(rgb(theme::TEXT_SECONDARY))
                    .child(format!("Cámara seleccionada: {camera_name}")),
            );

        let mut devices_panel = panel().child(section_title("Dispositivos")).child(
            button("Actualizar dispositivos", rgb(theme::ACCENT_TEAL))
                .on_click(cx.listener(|this, _, _, cx| this.detect_devices(cx))),
        );
        for (menu, title, names, current) in [
            (
                DeviceMenu::Camera,
                "Cámara",
                &self.devices.cameras,
                &camera_name,
            ),
            (
                DeviceMenu::Microphone,
                "Micrófono",
                &self.devices.audio,
                &audio_device_name,
            ),
        ] {
            devices_panel = devices_panel.child(
                div()
                    .id(title)
                    .p_2()
                    .mt_2()
                    .bg(rgb(theme::ACCENT))
                    .cursor_pointer()
                    .child(format!("{title}: {current} ▾"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.device_menu = (this.device_menu != Some(menu)).then_some(menu);
                        cx.notify();
                    })),
            );
            if self.device_menu == Some(menu) {
                if names.is_empty() {
                    devices_panel = devices_panel.child("No hay dispositivos disponibles");
                }
                for (index, name) in names.iter().enumerate() {
                    devices_panel = devices_panel.child(
                        div()
                            .id((title, index))
                            .p_2()
                            .cursor_pointer()
                            .bg(rgb(theme::ACCENT_SUBTLE))
                            .child(name.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                match menu {
                                    DeviceMenu::Camera => {
                                        this.selected_camera = index;
                                        this.quality_menu = None;
                                    }
                                    DeviceMenu::Microphone => this.selected_audio = index,
                                }
                                this.device_menu = None;
                                cx.notify();
                            })),
                    );
                }
            }
        }
        let devices_panel = devices_panel.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .pt_2()
                .child(
                    button("Añadir micro", rgb(theme::ACCENT_ADD))
                        .on_click(cx.listener(|this, _, _, cx| this.add_audio_device(cx))),
                )
                .child(
                    button("Quitar micro", rgb(theme::CONTROL_MUTED))
                        .on_click(cx.listener(|this, _, _, cx| this.remove_audio_device(cx))),
                ),
        );

        let audio_panel =
            panel()
                .child(section_title("Audio"))
                .child(
                    button(
                        if self.settings.pc_audio_enabled {
                            "Audio del PC: activado"
                        } else {
                            "Audio del PC: desactivado"
                        },
                        rgb(theme::ACCENT),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.recorder.is_some() {
                            this.status = "Detén la captura para cambiar el audio del PC".into();
                        } else {
                            this.settings.pc_audio_enabled = !this.settings.pc_audio_enabled;
                            if let Err(error) = this.settings.save() {
                                this.status = error.into();
                            }
                        }
                        cx.notify();
                    })),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .pt_3()
                        .child(div().text_sm().text_color(rgb(theme::TEXT_BODY)).child(
                            if self.settings.audio_enabled {
                                "Micrófonos activados"
                            } else {
                                "Micrófonos desactivados"
                            },
                        ))
                        .child(
                            button(
                                if self.settings.audio_enabled {
                                    "Desactivar micros"
                                } else {
                                    "Activar micros"
                                },
                                rgb(theme::ACCENT),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_audio(cx))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .pt_2()
                        .child(
                            button(
                                if self.settings.audio_muted {
                                    "Activar sonido"
                                } else {
                                    "Silenciar"
                                },
                                rgb(theme::CONTROL_MUTED),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(theme::TEXT_SECONDARY))
                                        .child("Ganancia"),
                                )
                                .child(button("−", rgb(theme::ACCENT_SUBTLE)).on_click(
                                    cx.listener(|this, _, _, cx| this.adjust_gain(-0.1, cx)),
                                ))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(rgb(theme::TEXT_BODY))
                                        .child(format!("{:.0}%", self.settings.audio_gain * 100.)),
                                )
                                .child(button("+", rgb(theme::ACCENT_SUBTLE)).on_click(
                                    cx.listener(|this, _, _, cx| this.adjust_gain(0.1, cx)),
                                )),
                        ),
                );

        let stream_panel = panel()
            .child(section_title("Emisión"))
            .child(div().pt_2().text_sm().child("Servidor RTMP / RTMPS"))
            .child(self.stream_server.clone())
            .child(
                div()
                    .pt_2()
                    .text_sm()
                    .child("Clave de emisión (opcional si la URL ya la incluye)"),
            )
            .child(self.stream_key.clone())
            .child(
                div().pt_2().child(
                    button("Guardar emisión", rgb(theme::ACCENT))
                        .on_click(cx.listener(|this, _, _, cx| this.save_stream(cx))),
                ),
            )
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .child("Los cambios se aplican al iniciar la siguiente emisión."),
            );
        let settings_column = div()
            .id("settings-scroll")
            .overflow_y_scroll()
            .min_h_0()
            .flex_shrink_0()
            .w(px(self.settings.layout.sidebar_width))
            .flex()
            .flex_col()
            .gap_2()
            .child(self.sized_panel(0, scene_panel, cx))
            .child(self.sized_panel(1, sources_panel, cx))
            .child(self.sized_panel(2, devices_panel, cx))
            .child(self.sized_panel(3, audio_panel, cx))
            .child(self.sized_panel(4, stream_panel, cx));

        let transport =
            div()
                .flex()
                .items_center()
                .gap_2()
                .pt_1()
                .when(running, |bar| {
                    bar.child(
                        button(
                            if streaming {
                                "Detener directo"
                            } else {
                                "Detener grabación"
                            },
                            rgb(theme::STOP),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                    )
                })
                .when(!running, |bar| {
                    bar.child(button("Iniciar grabación", rgb(theme::START)).on_click(
                        cx.listener(|this, _, _, cx| this.start(OutputMode::Recording, cx)),
                    ))
                    .child(
                        button("Emitir en directo", rgb(theme::ACCENT)).on_click(
                            cx.listener(|this, _, _, cx| this.start(OutputMode::Streaming, cx)),
                        ),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(rgb(theme::TEXT_SECONDARY))
                        .child(format!("{mode} - Destino: {output}")),
                );

        let status_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme::BORDER_SUBTLE))
            .bg(rgb(theme::SURFACE))
            .px_4()
            .py_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(if running {
                        rgb(theme::RECORDING)
                    } else {
                        rgb(theme::READY)
                    }))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::TEXT_STATUS))
                            .child(status),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(theme::TEXT_SECONDARY))
                    .child("Configuración avanzada: capture-config.json"),
            );

        div()
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                    let Some(resize) = &this.resize else { return };
                    if event.pressed_button != Some(gpui::MouseButton::Left) {
                        this.resize = None;
                        return;
                    }
                    match resize.index {
                        Some(index) => {
                            this.settings.layout.panel_heights[index] = (resize.initial
                                + f32::from(event.position.y - resize.origin.y))
                            .clamp(100., 1200.)
                        }
                        None => {
                            let max = (f32::from(window.viewport_size().width) - 280.).max(260.);
                            this.settings.layout.sidebar_width = (resize.initial
                                - f32::from(event.position.x - resize.origin.x))
                            .clamp(260., max);
                        }
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resize.take().is_some() {
                        if let Err(error) = this.settings.save() {
                            this.status = error.into();
                        }
                        cx.notify();
                    }
                }),
            )
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme::CANVAS))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .p_3()
            .gap_2()
            .child(header)
            .child(
                div()
                    .flex()
                    .gap_3()
                    .min_h_0()
                    .flex_1()
                    .child(preview)
                    .child(
                        div()
                            .w(px(8.))
                            .flex_shrink_0()
                            .bg(rgb(theme::BORDER))
                            .cursor(gpui::CursorStyle::ResizeLeftRight)
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                                    this.resize = Some(ResizePanel {
                                        index: None,
                                        origin: event.position,
                                        initial: this.settings.layout.sidebar_width,
                                    });
                                    cx.stop_propagation();
                                }),
                            ),
                    )
                    .child(settings_column),
            )
            .child(transport)
            .child(status_bar)
    }
}

fn panel() -> gpui::Div {
    div()
        .flex_shrink_0()
        .rounded_lg()
        .border_1()
        .border_color(rgb(theme::BORDER))
        .bg(rgb(theme::SURFACE))
        .p_3()
}

fn section_title(label: &'static str) -> gpui::Div {
    div()
        .text_xs()
        .font_weight(700.0.into())
        .text_color(rgb(theme::TEXT_SECONDARY))
        .child(label)
}
fn button(label: &'static str, color: gpui::Rgba) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .px_3()
        .py_2()
        .rounded_md()
        .bg(color)
        .text_color(rgb(theme::TEXT_ON_ACCENT))
        .font_weight(600.0.into())
        .cursor_pointer()
        .child(label)
}

fn main() {
    application().run(|cx: &mut App| {
        text_input::bind_keys(cx);
        let bounds = Bounds::maximized(None, cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Maximized(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let settings = Settings::load();
                let (server, key) = settings
                    .stream_url
                    .rsplit_once('/')
                    .filter(|(server, _)| {
                        server.contains("://")
                            && server.split("://").nth(1).unwrap_or("").contains('/')
                    })
                    .map(|(server, key)| (server.to_owned(), key.to_owned()))
                    .unwrap_or((settings.stream_url.clone(), String::new()));
                let stream_server = cx.new(|cx| {
                    text_input::TextInput::new(server, "rtmps://servidor/live", false, cx)
                });
                let stream_key =
                    cx.new(|cx| text_input::TextInput::new(key, "Clave de emisión", true, cx));
                let app = cx.new(|_| CaptureApp {
                    resize: None,
                    stream_server,
                    stream_key,
                    settings,
                    devices: DiscoveredDevices::default(),
                    screens: vec![],
                    quality_menu: None,
                    probing_camera: false,
                    show_screens: false,
                    device_menu: None,
                    selected_camera: 0,
                    selected_audio: 0,
                    recorder: None,
                    status: "Preparando FFmpeg...".into(),
                    output: "(sin iniciar)".into(),
                    ffmpeg_path: None,
                    preview_task: None,
                    preview_process: None,
                    preview_cancel: None,
                    preview_image: None,
                });
                app.update(cx, |this, cx| {
                    this.prepare_ffmpeg(window, cx);
                    this.detect_devices(cx);
                });
                app
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
