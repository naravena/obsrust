mod audio_monitor;
mod audio_timeline;
mod config;
mod devices;
mod ffmpeg;
mod ffmpeg_process;
mod output_state;
mod pc_audio;
mod preview;
mod scene_editor;
mod scenes;
mod text_input;
mod ui;
mod ui_theme;

#[cfg(test)]
mod audio_tests;
#[cfg(test)]
#[path = "core_tests.rs"]
mod core_tests;
#[cfg(test)]
mod output_tests;
#[cfg(test)]
mod scene_tests;

use config::{OutputMode, Settings};
use devices::{
    CameraMode, DiscoveredDevices, camera_modes, desktop_screens, enumerate_directshow_devices,
};
use ffmpeg::{build_ffmpeg_args, log_ffmpeg_command, read_ffmpeg_log, resolve_or_download_ffmpeg};
use gpui::{
    App, Bounds, Context, RenderImage, SharedString, Window, WindowBounds, WindowOptions,
    prelude::*,
};
use gpui_platform::application;
use preview::{PREVIEW_FPS, read_preview_frames};
use scenes::{CaptureTarget, Overlay};
use std::{
    fs,
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use ui::{DeviceMenu, ResizePanel};

struct CaptureApp {
    config: config::ConfigStore,
    config_message: Option<String>,
    resize: Option<ResizePanel>,
    workspace: ui::WorkspaceState,
    workspace_focus: gpui::FocusHandle,
    editor: scene_editor::Editor,
    image_picker: Option<gpui::Task<()>>,
    stream_server: gpui::Entity<text_input::TextInput>,
    stream_key: gpui::Entity<text_input::TextInput>,
    settings: Settings,
    devices: DiscoveredDevices,
    devices_checked: bool,
    device_error: Option<String>,
    detecting_devices: bool,
    missing_images: std::collections::BTreeSet<PathBuf>,
    device_scan: Option<gpui::Task<()>>,
    device_poll: Option<gpui::Task<()>>,
    screens: Vec<CaptureTarget>,
    quality_menu: Option<(String, Vec<CameraMode>)>,
    probing_camera: bool,
    show_screens: bool,
    device_menu: Option<DeviceMenu>,
    selected_camera: usize,
    selected_audio: usize,
    audio_monitor: Option<audio_monitor::SharedMonitor>,
    processes: Arc<ffmpeg_process::ProcessManager>,
    closing: bool,
    close_ready: bool,
    shutdown_task: Option<gpui::Task<()>>,
    prepare_task: Option<gpui::Task<()>>,
    quality_task: Option<gpui::Task<()>>,
    quality_process: Option<ffmpeg_process::ProcessHandle>,
    preview_watch: Option<gpui::Task<()>>,
    recorder_watch: Option<gpui::Task<()>>,
    pending_preview: Option<Arc<AtomicBool>>,
    recorder: Option<ffmpeg_process::ProcessHandle>,
    status: SharedString,
    output: SharedString,
    ffmpeg_path: Option<PathBuf>,
    preview_task: Option<gpui::Task<()>>,
    preview_process: Option<ffmpeg_process::ProcessHandle>,
    preview_cancel: Option<Arc<AtomicBool>>,
    preview_image: Option<Arc<RenderImage>>,
    output_state: output_state::OutputState,
    preview_session: Option<output_state::Session>,
    capture_session: Option<output_state::Session>,
}

impl CaptureApp {
    fn save_settings(&mut self) -> Result<(), String> {
        match self.config.save(&self.settings) {
            Ok(()) => {
                self.config_message = None;
                Ok(())
            }
            Err(error) => {
                let error = config::redact(&error, &self.settings.stream_url);
                eprintln!("[configuración] {error}");
                self.config_message = Some(error.clone());
                Err(error)
            }
        }
    }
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
            self.status = match self.save_settings() {
                Ok(()) => "Configuración de emisión guardada".into(),
                Err(error) => format!("No se pudo guardar: {error}").into(),
            };
        }
        cx.notify();
    }

    fn prepare_ffmpeg(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.status = "Comprobando FFmpeg; la primera descarga necesita Internet...".into();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { resolve_or_download_ffmpeg() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.closing {
                    return;
                }
                match result {
                    Ok(path) => {
                        this.status = format!("FFmpeg listo: {}", path.display()).into();
                        this.ffmpeg_path = Some(path);
                        this.start_preview(cx);
                    }
                    Err(error) => {
                        let session = this.output_state.begin(output_state::Kind::Preview);
                        this.preview_session = Some(session);
                        this.latch_output_error(
                            session,
                            format!("No se pudo preparar FFmpeg: {error}"),
                        );
                    }
                }
                cx.notify();
            });
        });
        self.prepare_task = Some(task);
        cx.notify();
    }

    fn start_preview(&mut self, cx: &mut Context<Self>) {
        if self.config.is_blocked()
            || self.closing
            || self.probing_camera
            || self.recorder.is_some()
            || self.preview_process.is_some()
        {
            return;
        }
        let Some(ffmpeg) = self.ffmpeg_path.clone() else {
            return;
        };
        let session = self.output_state.begin(output_state::Kind::Preview);
        self.preview_session = Some(session);
        let mut settings = self.config.capture_settings(&self.settings);
        settings.fps = PREVIEW_FPS;
        settings.audio_enabled = false;
        settings.audio_devices.clear();
        settings.output_mode = OutputMode::Recording;
        let args = match build_ffmpeg_args(&settings, None, true, None) {
            Ok(args) => args,
            Err(error) => {
                self.latch_output_error(
                    session,
                    format!("No se pudo preparar la previsualización: {error}"),
                );
                cx.notify();
                return;
            }
        };
        let evidence = output_state::Evidence::new(output_state::Kind::Preview);
        let (mut sender, receiver) = preview::channel();
        sender.evidence = Some(evidence.clone());
        let cancelled = Arc::new(AtomicBool::new(false));

        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let log = diagnostics.clone();

        let secret = self.settings.stream_url.clone();
        let log_secret = secret.clone();
        let mut options = ffmpeg_process::ProcessOptions::new(false, self.pending_preview.take());
        options.output_evidence = Some(evidence.clone());
        let process = self.processes.spawn(
            options,
            move || {
                log_ffmpeg_command(&ffmpeg, &args, &secret);
                let mut command = Command::new(ffmpeg);
                command
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                Ok((command, None))
            },
            move |stdout| read_preview_frames(stdout, sender),
            move |stderr| read_ffmpeg_log(stderr, log, "vista previa", &log_secret),
        );
        match process {
            Ok(process) => {
                let result = process.result.clone();
                self.preview_process = Some(process);
                self.preview_cancel = Some(cancelled);
                self.status = "Iniciando previsualización; esperando el primer fotograma…".into();
                self.consume_preview_frames(receiver, evidence, session, cx);
                self.preview_watch = Some(cx.spawn(async move |this, cx| {
                    let result = result.recv().await;
                    let _ = this.update(cx, |this, cx| {
                        if this.preview_session != Some(session) {
                            return;
                        }
                        this.preview_process = None;
                        this.preview_task.take();
                        if let Some(previous) = this.preview_image.take() {
                            cx.drop_image(previous, None);
                        }
                        if !this.closing {
                            let log = diagnostics.lock().unwrap_or_else(|e| e.into_inner());
                            match result {
                                Ok(outcome) => {
                                    this.status = this
                                        .output_state
                                        .finish(
                                            session,
                                            &outcome,
                                            &String::from_utf8_lossy(&log),
                                            &this.settings.stream_url,
                                        )
                                        .into()
                                }
                                Err(error) => this.output_state.fail(
                                    session,
                                    format!("Falló el supervisor de previsualización: {error}"),
                                ),
                            }
                            cx.notify();
                        }
                    });
                }));
            }
            Err(error) => {
                self.latch_output_error(
                    session,
                    format!("No se pudo iniciar la previsualización: {error}"),
                );
            }
        }
        cx.notify();
    }
    fn latch_output_error(&mut self, session: output_state::Session, reason: String) {
        let outcome = ffmpeg_process::ProcessOutcome {
            status: None,
            forced: false,
            cancelled: false,
            error: Some(reason),
        };
        let message = output_state::failure(session.kind, &outcome, "", &self.settings.stream_url);
        self.output_state.fail(session, message.clone());
        self.status = message.into();
    }
    fn consume_preview_frames(
        &mut self,
        receiver: preview::Consumer,
        evidence: output_state::SharedEvidence,
        session: output_state::Session,
        cx: &mut Context<Self>,
    ) {
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            while let Some(frame) = receiver.next().await {
                let result = this.update(cx, |this, cx| {
                    if !matches!(
                        this.output_state.phase(session),
                        Some(
                            output_state::Phase::Starting
                                | output_state::Phase::Active
                                | output_state::Phase::Stopping
                        )
                    ) {
                        return;
                    }
                    match frame {
                        Ok(pixels) => {
                            if let Some(image) = preview::render_image(pixels) {
                                if let Some(previous) = this.preview_image.replace(image) {
                                    cx.drop_image(previous, None);
                                }
                                if session.kind == output_state::Kind::Preview
                                    || evidence.try_lock().is_ok_and(|e| e.active)
                                {
                                    let starting = this.output_state.phase(session)
                                        == Some(output_state::Phase::Starting);
                                    this.output_state.active(session);
                                    if starting && this.output_state.phase(session)
                                        == Some(output_state::Phase::Active)
                                    {
                                        this.status = match session.kind {
                                            output_state::Kind::Preview => "Previsualización activa",
                                            output_state::Kind::Recording => "Grabando: FFmpeg confirma paquetes escritos",
                                            output_state::Kind::Streaming => "Emitiendo: salida FFmpeg activa; recepción remota no verificada",
                                        }.into();
                                    }
                                }
                            }
                        }
                        Err(message) => this
                            .output_state
                            .fail(session, config::redact(&message, &this.settings.stream_url)),
                    }
                    cx.notify();
                });
                if result.is_err() {
                    break;
                }
            }
        }));
    }

    fn stop_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_session = None;
        self.output_state.clear_preview();
        if let Some(previous) = self.preview_image.take() {
            cx.drop_image(previous, None);
        }
        self.preview_task.take();
        self.preview_watch.take();
        if let Some(cancelled) = self.preview_cancel.take() {
            cancelled.store(true, Ordering::Release);
        }
        if let Some(process) = self.preview_process.take() {
            self.pending_preview = Some(process.completion());
            process.stop();
        }
    }

    fn begin_shutdown(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        self.processes.request_shutdown();
        self.stop_preview(cx);
        self.prepare_task.take();
        self.image_picker.take();
        self.device_scan.take();
        self.device_poll.take();
        self.quality_task.take();
        self.quality_process.take();
        self.recorder_watch.take();
        self.status = "Cerrando FFmpeg y finalizando los archivos…".into();
        let processes = self.processes.clone();
        self.shutdown_task = Some(cx.spawn_in(window, async move |this, cx| {
            let warnings = cx
                .background_executor()
                .spawn(async move { processes.shutdown() })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.recorder = None;
                this.close_ready = true;
                if warnings.is_empty() {
                    window.remove_window();
                    cx.quit();
                } else {
                    this.status = format!(
                        "{}. Los procesos ya se han recogido; puedes cerrar la ventana.",
                        warnings.join(". ")
                    )
                    .into();
                    eprintln!("[cierre] {}", this.status);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
    fn detect_devices(&mut self, cx: &mut Context<Self>) {
        if self.closing || self.detecting_devices {
            return;
        }
        self.detecting_devices = true;
        let effective = self.config.capture_settings(&self.settings);
        let paths = self
            .settings
            .scenes
            .iter()
            .flat_map(|scene| scene.overlays.iter())
            .zip(
                effective
                    .scenes
                    .iter()
                    .flat_map(|scene| scene.overlays.iter()),
            )
            .filter_map(|(raw, effective)| match (&raw.kind, &effective.kind) {
                (
                    Overlay::Image { path: raw, .. },
                    Overlay::Image {
                        path: effective, ..
                    },
                ) => Some((raw.clone(), effective.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        let worker = cx.background_executor().spawn(async move {
            let devices = enumerate_directshow_devices();
            let screens = desktop_screens();
            let missing = paths
                .into_iter()
                .filter_map(|(raw, path)| (!path.is_file()).then_some(raw))
                .collect();
            (devices, screens, missing)
        });
        self.device_scan = Some(cx.spawn(async move |this, cx| {
            let (devices, screens, missing) = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.detecting_devices = false;
                if this.closing {
                    return;
                }
                this.screens = screens;
                this.missing_images = missing;
                match devices {
                    Ok(devices) => {
                        let camera =
                            this.settings.preferred_camera.as_deref().or_else(|| {
                                match this.settings.active_target() {
                                    CaptureTarget::Camera { device } => Some(device.as_str()),
                                    _ => None,
                                }
                            });
                        this.selected_camera = devices::preferred_index(&devices.cameras, camera)
                            .unwrap_or(usize::MAX);
                        this.selected_audio = devices::preferred_index(
                            &devices.audio,
                            this.settings.preferred_audio.as_deref().or_else(|| {
                                this.settings.audio_devices.first().map(String::as_str)
                            }),
                        )
                        .unwrap_or(usize::MAX);
                        this.devices = devices;
                        this.devices_checked = true;
                        this.device_error = None;
                    }
                    Err(error) => {
                        this.device_error = Some(format!(
                            "No se pudo comprobar la disponibilidad de dispositivos: {error}"
                        ))
                    }
                }
                cx.notify();
            });
        }));
    }
    fn poll_devices(&mut self, cx: &mut Context<Self>) {
        self.device_poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(5))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.closing {
                            false
                        } else {
                            this.detect_devices(cx);
                            true
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }
    fn quality_device(&self) -> Option<&str> {
        let scene = self.settings.scenes.get(self.settings.active_scene)?;
        match scene.selected()? {
            0 => match self.settings.active_target() {
                CaptureTarget::Camera { device } => Some(device),
                _ => None,
            },
            index => match &scene.overlays.get(index - 1)?.kind {
                Overlay::Camera { device, .. } => Some(device),
                _ => None,
            },
        }
    }

    fn choose_quality(&mut self, cx: &mut Context<Self>) {
        if self.closing || self.recorder.is_some() || self.probing_camera {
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
        let log = Arc::new(Mutex::new(Ok(Vec::new())));
        let reader_log = log.clone();
        let query_device = device.clone();
        let mut options = ffmpeg_process::ProcessOptions::new(false, self.pending_preview.take());
        options.runtime_limit = Some(std::time::Duration::from_secs(15));
        let process = self.processes.spawn(
            options,
            move || {
                let mut command = Command::new(ffmpeg);
                command
                    .args(["-hide_banner", "-list_options", "true", "-f", "dshow", "-i"])
                    .arg(format!("video={query_device}"))
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                Ok((command, None))
            },
            |mut stdout| {
                let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            },
            move |mut stderr| {
                let mut bytes = Vec::new();
                let result = stderr.read_to_end(&mut bytes).map(|_| bytes);
                *reader_log.lock().unwrap_or_else(|error| error.into_inner()) = result;
            },
        );
        let process = match process {
            Ok(process) => process,
            Err(error) => {
                self.start_preview(cx);
                self.status = error.to_string().into();
                cx.notify();
                return;
            }
        };
        let result = process.result.clone();
        self.quality_process = Some(process);
        self.probing_camera = true;
        self.status = format!("Consultando modos de {device}…").into();
        self.quality_task = Some(cx.spawn(async move |this, cx| {
            let outcome = result.recv().await;
            let _ = this.update(cx, |this, cx| {
                this.quality_process = None;
                this.probing_camera = false;
                if this.closing {
                    return;
                }
                let modes = match outcome {
                    Ok(outcome) if outcome.error.is_none() && !outcome.cancelled => {
                        let log = log.lock().unwrap_or_else(|error| error.into_inner());
                        match &*log {
                            Ok(bytes) => camera_modes(bytes, &device),
                            Err(error) => {
                                Err(format!("No se pudo leer la consulta de modos: {error}"))
                            }
                        }
                    }
                    Ok(outcome) => {
                        Err(outcome.error.unwrap_or_else(|| "Consulta cancelada".into()))
                    }
                    Err(error) => Err(error.to_string()),
                };
                this.start_preview(cx);
                if this.quality_device() == Some(device.as_str()) {
                    match modes {
                        Ok(modes) => this.quality_menu = Some((device, modes)),
                        Err(error) => this.status = error.into(),
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
    fn add_camera_overlay(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(device) = self.devices.cameras.get(self.selected_camera).cloned() else {
            self.status = "Selecciona una cámara disponible".into();
            cx.notify();
            return;
        };
        let previous = self.settings.clone();
        let Some(scene) = self.settings.scenes.get_mut(self.settings.active_scene) else {
            return;
        };
        if (scene.primary_present && matches!(scene.target.as_ref().unwrap_or(&self.settings.target),CaptureTarget::Camera{device:existing} if existing==&device)) || scene.overlays.iter().any(|source|matches!(&source.kind,Overlay::Camera{device:existing,..} if existing==&device)) {self.status="Esa cámara ya está añadida a la escena".into();cx.notify();return;}
        scene.add(Overlay::Camera {
            device,
            x: 32,
            y: 32,
            width: 480,
            height: 270,
        });
        self.commit_scene_edit(previous, cx);
    }
    fn use_camera_as_source(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(device) = self.devices.cameras.get(self.selected_camera).cloned() else {
            return;
        };
        let previous = self.settings.clone();
        let Some(scene) = self.settings.scenes.get_mut(self.settings.active_scene) else {
            return;
        };
        match scene.set_primary(CaptureTarget::Camera { device }) {
            Ok(()) => self.commit_scene_edit(previous, cx),
            Err(error) => {
                self.status = error.into();
                cx.notify();
            }
        }
    }
    fn select_screen(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Detén la captura para cambiar de pantalla".into();
        } else {
            self.show_screens = !self.show_screens;
            self.detect_devices(cx);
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
        let previous = self.settings.clone();
        self.settings.audio_devices.push(device.clone());
        self.settings.audio_enabled = true;
        self.commit_scene_edit(previous, cx);
        cx.notify();
    }

    fn remove_audio_device(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.status = "Deten la captura para modificar las entradas de audio".into();
            cx.notify();
            return;
        }
        let Some(device) = self
            .devices
            .audio
            .get(self.selected_audio)
            .or(self.settings.preferred_audio.as_ref())
        else {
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
        let previous = self.settings.clone();
        self.settings.audio_devices.remove(index);
        self.settings.audio_enabled = !self.settings.audio_devices.is_empty();
        self.commit_scene_edit(previous, cx);
        cx.notify();
    }

    fn start(&mut self, mode: OutputMode, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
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
        let kind = match mode {
            OutputMode::Recording => output_state::Kind::Recording,
            OutputMode::Streaming => output_state::Kind::Streaming,
        };
        let session = self.output_state.begin(kind);
        self.capture_session = Some(session);
        if let Err(error) = self.save_settings() {
            self.latch_output_error(
                session,
                format!("No se pudo guardar la configuración: {error}"),
            );
            cx.notify();
            return;
        }
        let output_dir = self.config.recording_dir(&self.settings);
        if matches!(mode, OutputMode::Recording)
            && let Err(error) = fs::create_dir_all(&output_dir)
        {
            self.latch_output_error(
                session,
                format!("No se pudo crear la carpeta de salida: {error}"),
            );
            cx.notify();
            return;
        }
        let mut settings = self.config.capture_settings(&self.settings);
        settings.output_mode = mode;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let output = output_dir.join(format!(
            "captura-{timestamp}.{}",
            self.settings.recording_format
        ));
        let args = match build_ffmpeg_args(
            &settings,
            Some(&output),
            false,
            settings.pc_audio_enabled.then_some("tcp://127.0.0.1:0"),
        ) {
            Ok(args) => args,
            Err(error) => {
                self.latch_output_error(session, error);
                self.start_preview(cx);
                cx.notify();
                return;
            }
        };

        self.stop_preview(cx);
        let evidence = output_state::Evidence::new(kind);
        let (mut sender, receiver) = preview::channel();
        sender.evidence = Some(evidence.clone());
        let log_evidence = evidence.clone();
        let log = Arc::new(Mutex::new(Vec::new()));
        let reader_log = log.clone();
        let secret = self.settings.stream_url.clone();
        let log_secret = secret.clone();
        let pc_audio_enabled = settings.pc_audio_enabled;
        let monitor = audio_monitor::AudioMonitor::new(&settings);
        self.audio_monitor = if monitor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tracks
            .is_empty()
        {
            None
        } else {
            Some(monitor.clone())
        };
        let launch_monitor = monitor.clone();
        let log_monitor = self.audio_monitor.clone();
        let mut options = ffmpeg_process::ProcessOptions::new(true, self.pending_preview.take());
        options.audio_monitor = self.audio_monitor.clone();
        options.output_evidence = Some(evidence.clone());
        let process = self.processes.spawn(
            options,
            move || {
                let loopback = if pc_audio_enabled {
                    Some(pc_audio::Loopback::open_monitored(launch_monitor)?)
                } else {
                    None
                };
                let mut args = args;
                if let Some(audio) = &loopback {
                    for arg in &mut args {
                        if arg == "tcp://127.0.0.1:0" {
                            *arg = audio.url.clone();
                        }
                    }
                }
                log_ffmpeg_command(&ffmpeg, &args, &secret);
                let mut command = Command::new(ffmpeg);
                command
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                Ok((command, loopback))
            },
            move |stdout| read_preview_frames(stdout, sender),
            move |stderr| {
                ffmpeg::read_ffmpeg_log_observed(
                    stderr,
                    reader_log,
                    "captura",
                    &log_secret,
                    log_monitor,
                    Some(log_evidence),
                )
            },
        );
        match process {
            Ok(process) => {
                let result = process.result.clone();
                self.settings.output_mode = mode;
                self.output = match mode {
                    OutputMode::Recording => output.display().to_string().into(),
                    OutputMode::Streaming => "Servidor de emisión".into(),
                };
                self.status = match mode {
                    OutputMode::Recording => {
                        "Preparando grabación; esperando paquetes escritos por FFmpeg…".into()
                    }
                    OutputMode::Streaming => {
                        "Preparando RTMP; aún no se ha confirmado actividad de salida…".into()
                    }
                };
                self.recorder = Some(process);
                self.consume_preview_frames(receiver, evidence, session, cx);
                self.recorder_watch = Some(cx.spawn(async move |this, cx| {
                    let result = result.recv().await;
                    let _ = this.update(cx, |this, cx| {
                        if this.capture_session != Some(session) {
                            return;
                        }
                        this.recorder = None;
                        this.preview_task.take();
                        if this.closing {
                            return;
                        }
                        let message = match result {
                            Ok(outcome) => {
                                let log = log.lock().unwrap_or_else(|e| e.into_inner());
                                this.output_state.finish(
                                    session,
                                    &outcome,
                                    &String::from_utf8_lossy(&log),
                                    &this.settings.stream_url,
                                )
                            }
                            Err(error) => {
                                let message = format!("Falló el supervisor de salida: {error}");
                                this.output_state.fail(session, message.clone());
                                message
                            }
                        };
                        let message = config::redact(&message, &this.settings.stream_url);
                        eprintln!("[captura] {message}");
                        this.start_preview(cx);
                        this.status = message.into();
                        cx.notify();
                    });
                }));
            }
            Err(error) => {
                self.start_preview(cx);
                self.latch_output_error(session, format!("No se pudo iniciar FFmpeg: {error}"));
            }
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(process) = self.recorder.as_ref() else {
            return;
        };
        process.stop();
        if let Some(session) = self.capture_session {
            self.output_state.stop(session);
        }
        self.status = "Finalizando captura (máximo 5 segundos antes del cierre forzado)…".into();
        cx.notify();
    }
    fn cycle_scene(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let previous = self.settings.clone();
        self.settings.active_scene =
            scenes::next_scene_index(self.settings.active_scene, self.settings.scenes.len());
        self.commit_scene_edit(previous, cx);
    }
    fn new_scene(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let previous = self.settings.clone();
        self.settings.active_scene = scenes::append_scene(&mut self.settings.scenes);
        self.commit_scene_edit(previous, cx);
    }
    fn remove_camera_from_scene(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(device) = self.devices.cameras.get(self.selected_camera) else {
            return;
        };
        let previous = self.settings.clone();
        let Some(scene) = self.settings.scenes.get_mut(self.settings.active_scene) else {
            return;
        };
        let Some(index) = scene.overlays.iter().position(
            |source| matches!(&source.kind,Overlay::Camera{device:added,..} if added==device),
        ) else {
            return;
        };
        match scene.remove(index + 1) {
            Ok(()) => self.commit_scene_edit(previous, cx),
            Err(error) => {
                self.status = error.into();
                cx.notify();
            }
        }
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
        self.status = match self.save_settings() {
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

fn main() {
    let processes = Arc::new(ffmpeg_process::ProcessManager::default());
    let app_processes = processes.clone();
    application().run(move |cx: &mut App| {
        let quit_processes = app_processes.clone();
        cx.on_app_quit(move |_| {
            quit_processes.request_shutdown();
            async {}
        })
        .detach();
        text_input::bind_keys(cx);
        let bounds = Bounds::maximized(None, cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Maximized(bounds)),
                window_min_size: Some(gpui::size(gpui::px(640.), gpui::px(480.))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Rust Capture".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let loaded = config::ConfigStore::load_default();
                let settings = loaded.settings;
                let config_message = loaded
                    .message
                    .map(|message| config::redact(&message, &settings.stream_url));
                if let Some(message) = &config_message {
                    eprintln!("[configuración] {message}");
                }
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
                let editor = scene_editor::Editor::new(&settings, cx);
                let app = cx.new(|cx| CaptureApp {
                    config: loaded.store,
                    config_message,
                    resize: None,
                    workspace: ui::WorkspaceState::default(),
                    workspace_focus: cx.focus_handle(),
                    editor,
                    image_picker: None,
                    stream_server,
                    stream_key,
                    settings,
                    devices: DiscoveredDevices::default(),
                    devices_checked: false,
                    device_error: None,
                    detecting_devices: false,
                    missing_images: Default::default(),
                    device_scan: None,
                    device_poll: None,
                    screens: vec![],
                    quality_menu: None,
                    probing_camera: false,
                    show_screens: false,
                    device_menu: None,
                    selected_camera: 0,
                    selected_audio: 0,
                    audio_monitor: None,
                    processes: app_processes,
                    closing: false,
                    close_ready: false,
                    shutdown_task: None,
                    prepare_task: None,
                    quality_task: None,
                    quality_process: None,
                    preview_watch: None,
                    recorder_watch: None,
                    pending_preview: None,
                    recorder: None,
                    status: "Preparando FFmpeg...".into(),
                    output: "(sin iniciar)".into(),
                    ffmpeg_path: None,
                    preview_task: None,
                    preview_process: None,
                    preview_cancel: None,
                    preview_image: None,
                    output_state: Default::default(),
                    preview_session: None,
                    capture_session: None,
                });
                let weak_app = app.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    weak_app
                        .update(cx, |this, cx| {
                            if this.close_ready {
                                cx.quit();
                                true
                            } else {
                                this.begin_shutdown(window, cx);
                                false
                            }
                        })
                        .unwrap_or(true)
                });
                app.update(cx, |this, cx| {
                    this.prepare_ffmpeg(window, cx);
                    this.detect_devices(cx);
                    this.poll_devices(cx);
                });
                app
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    // The event loop is no longer servicing UI events here. Also covers platform quit.
    for warning in processes.shutdown() {
        eprintln!("[cierre] {warning}");
    }
}
