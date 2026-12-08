use crate::{
    CaptureApp,
    config::{self, OutputMode},
    devices::CameraMode,
    scene_editor::{AddKind, Edit},
    scenes::{CaptureTarget, Overlay},
    ui_theme as t,
};
use gpui::{Context, ObjectFit, Render, Window, div, img, prelude::*, px, rgb};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum DeviceMenu {
    Camera,
    Microphone,
}
pub(crate) struct ResizePanel {
    origin: gpui::Point<gpui::Pixels>,
    initial: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Default)]
enum InspectorTab {
    #[default]
    Source,
    Devices,
    Streaming,
}
#[derive(Default)]
pub(crate) struct WorkspaceState {
    navigation_hidden: bool,
    inspector: Option<bool>,
    mixer: Option<bool>,
    tab: InspectorTab,
}
#[derive(Debug, PartialEq)]
struct WorkspaceLayout {
    navigation: bool,
    inspector: bool,
    mixer: bool,
    navigation_width: f32,
}
fn layout(width: f32, height: f32, state: &WorkspaceState) -> WorkspaceLayout {
    let inspector = state.inspector.unwrap_or(width >= t::WIDE_BREAKPOINT);
    WorkspaceLayout {
        navigation: !state.navigation_hidden && (!inspector || width >= t::WIDE_BREAKPOINT),
        inspector,
        mixer: state.mixer.unwrap_or(height >= t::MIXER_BREAKPOINT),
        navigation_width: if width >= t::WIDE_BREAKPOINT {
            t::NAV_WIDTH
        } else {
            t::NAV_COMPACT
        },
    }
}
fn inspector_width(available_width: f32, configured_width: f32) -> f32 {
    configured_width
        .clamp(t::INSPECTOR_MIN, t::INSPECTOR_MAX)
        .min(available_width - t::PREVIEW_MIN - t::HANDLE)
}
#[derive(Clone, Copy, Debug)]
enum Action {
    Navigation { visible: bool, compact: bool },
    Inspector(bool),
    Mixer(bool),
    Tab(InspectorTab),
    Scene(usize),
    Source(usize),
    Edit(Edit),
    Begin(AddKind),
    CancelEdit,
    PickImage,
    NewScene,
    NextScene,
    Screens,
    Screen(usize),
    CameraMenu,
    AudioMenu,
    Camera(usize),
    Audio(usize),
    Detect,
    UseCamera,
    AddCamera,
    RemoveCamera,
    Quality,
    Mode(usize),
    AddAudio,
    RemoveAudio,
    RemoveConfiguredAudio(usize),
    PcAudio,
    Microphones,
    Mute,
    GainDown,
    GainUp,
    SaveStream,
    Record,
    Stream,
    Stop,
    DismissOutputError,
    Refresh,
}
fn column() -> gpui::Div {
    div().flex().flex_col().gap(px(t::GAP)).min_w_0()
}
fn row() -> gpui::Div {
    div().flex().items_center().gap(px(t::GAP)).min_w_0()
}
fn title(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_size(px(t::TITLE))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(label.into())
}
fn muted(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_size(px(t::SMALL))
        .text_color(rgb(t::TEXT_MUTED))
        .child(label.into())
}
fn target_label(target: &CaptureTarget) -> String {
    match target {
        CaptureTarget::Desktop => "Escritorio completo".into(),
        CaptureTarget::Window { title } => format!("Ventana · {title}"),
        CaptureTarget::Region {
            x,
            y,
            width,
            height,
        } => format!("Pantalla · {width} × {height} · ({x}, {y})"),
        CaptureTarget::Camera { device } => device.clone(),
    }
}
fn overlay_label(overlay: &Overlay) -> String {
    match overlay {
        Overlay::Camera { device, .. } => device.clone(),
        Overlay::Image { path, .. } => format!(
            "Imagen · {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
        Overlay::Text { text, .. } => format!(
            "Texto · {}{}",
            text.chars().take(48).collect::<String>(),
            if text.chars().count() > 48 { "…" } else { "" }
        ),
    }
}
impl CaptureApp {
    pub(crate) fn editable(&self) -> bool {
        self.recorder.is_none()
            && !self.closing
            && !self.probing_camera
            && !self.config.is_blocked()
    }
    fn ui_action(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Navigation { visible, compact } => {
                self.workspace.navigation_hidden = !visible;
                if visible && compact {
                    self.workspace.inspector = Some(false);
                }
            }
            Action::Inspector(visible) => self.workspace.inspector = Some(visible),
            Action::Mixer(visible) => self.workspace.mixer = Some(visible),
            Action::Tab(tab) => self.workspace.tab = tab,
            Action::Source(index) => {
                if let Some(scene) = self.settings.scenes.get_mut(self.settings.active_scene) {
                    if let Err(error) = scene.select(index) {
                        self.status = error.into();
                        return;
                    }
                }
                if !self.config.is_blocked() {
                    let _ = self.save_settings();
                }
                self.reload_editor(cx);
            }
            Action::Edit(edit) => self.edit_scene(edit, cx),
            Action::Begin(kind) => {
                if self.editable() {
                    self.editor.begin(kind, cx);
                    self.workspace.tab = InspectorTab::Source;
                    self.workspace.inspector = Some(true);
                }
            }
            Action::CancelEdit => self.reload_editor(cx),
            Action::PickImage => self.choose_image(cx),
            Action::Stop => self.stop(cx),
            Action::DismissOutputError => {
                let old = self.output_state.error.clone();
                self.output_state.dismiss();
                if old.as_deref() == Some(self.status.as_ref()) {
                    self.status = self.output_state.label().into();
                }
            }
            Action::Detect => self.detect_devices(cx),
            _ if !self.editable() => return,
            Action::Scene(index) => {
                if index >= self.settings.scenes.len() {
                    return;
                }
                let previous = self.settings.clone();
                self.settings.active_scene = index;
                self.commit_scene_edit(previous, cx);
            }
            Action::NewScene => self.new_scene(cx),
            Action::NextScene => self.cycle_scene(cx),
            Action::Screens => {
                self.select_screen(cx);
                self.workspace.tab = InspectorTab::Source;
                self.workspace.inspector = Some(true);
            }
            Action::Screen(index) => {
                if let (Some(screen), Some(scene)) = (
                    self.screens.get(index).cloned(),
                    self.settings.scenes.get_mut(self.settings.active_scene),
                ) {
                    let _ = scene;
                    let previous = self.settings.clone();
                    match self.settings.scenes[self.settings.active_scene].set_primary(screen) {
                        Ok(()) => {
                            self.show_screens = false;
                            self.commit_scene_edit(previous, cx)
                        }
                        Err(error) => self.status = error.into(),
                    };
                }
            }
            Action::CameraMenu => {
                self.device_menu = if self.device_menu == Some(DeviceMenu::Camera) {
                    None
                } else {
                    Some(DeviceMenu::Camera)
                }
            }
            Action::AudioMenu => {
                self.device_menu = if self.device_menu == Some(DeviceMenu::Microphone) {
                    None
                } else {
                    Some(DeviceMenu::Microphone)
                }
            }
            Action::Camera(index) => {
                if let Some(name) = self.devices.cameras.get(index).cloned() {
                    let old = self.settings.preferred_camera.clone();
                    self.settings.preferred_camera = Some(name);
                    if self.save_settings().is_ok() {
                        self.selected_camera = index;
                    } else {
                        self.settings.preferred_camera = old;
                    }
                }
                self.device_menu = None;
            }
            Action::Audio(index) => {
                if let Some(name) = self.devices.audio.get(index).cloned() {
                    let old = self.settings.preferred_audio.clone();
                    self.settings.preferred_audio = Some(name);
                    if self.save_settings().is_ok() {
                        self.selected_audio = index;
                    } else {
                        self.settings.preferred_audio = old;
                    }
                }
                self.device_menu = None;
            }
            Action::UseCamera => self.use_camera_as_source(cx),
            Action::AddCamera => self.add_camera_overlay(cx),
            Action::RemoveCamera => self.remove_camera_from_scene(cx),
            Action::Quality => {
                if !self.selected_locked() {
                    self.choose_quality(cx);
                }
            }
            Action::Mode(index) => {
                if self.selected_locked() {
                    return;
                }
                let previous = self.settings.clone();
                if let Some((device, modes)) = self.quality_menu.take() {
                    if index == 0 {
                        self.settings.camera_modes.remove(&device);
                    } else if let Some(mode) = modes.get(index - 1) {
                        self.settings.camera_modes.insert(device, mode.clone());
                    }
                    self.commit_scene_edit(previous, cx);
                }
            }
            Action::AddAudio => self.add_audio_device(cx),
            Action::RemoveAudio => self.remove_audio_device(cx),
            Action::RemoveConfiguredAudio(index) => {
                if index >= self.settings.audio_devices.len() {
                    return;
                }
                let previous = self.settings.clone();
                self.settings.audio_devices.remove(index);
                self.settings.audio_enabled = !self.settings.audio_devices.is_empty();
                self.commit_scene_edit(previous, cx);
            }
            Action::PcAudio => {
                self.settings.pc_audio_enabled = !self.settings.pc_audio_enabled;
                let _ = self.save_settings();
            }
            Action::Microphones => self.toggle_audio(cx),
            Action::Mute => self.toggle_mute(cx),
            Action::GainDown => self.adjust_gain(-0.1, cx),
            Action::GainUp => self.adjust_gain(0.1, cx),
            Action::SaveStream => self.save_stream(cx),
            Action::Record => self.start(OutputMode::Recording, cx),
            Action::Stream => self.start(OutputMode::Streaming, cx),
            Action::Refresh => {
                self.stop_preview(cx);
                self.start_preview(cx);
            }
        }
        cx.notify();
    }
    fn finish_panel_resize(&mut self, cx: &mut Context<Self>) {
        if self.resize.take().is_some() {
            let _ = self.save_settings();
            cx.notify();
        }
    }
    fn control(
        &self,
        label: impl Into<gpui::SharedString>,
        action: Action,
        enabled: bool,
        accent: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(format!("{action:?}"))
            .min_h(px(t::CONTROL_HEIGHT))
            .px(px(t::PAD))
            .py(px(t::GAP))
            .rounded(px(t::RADIUS))
            .border_1()
            .border_color(rgb(if accent && enabled {
                t::ACCENT
            } else {
                t::BORDER_CONTROL
            }))
            .bg(rgb(if accent && enabled {
                t::ACCENT
            } else {
                t::CONTROL
            }))
            .text_color(rgb(if enabled { t::TEXT } else { t::TEXT_DISABLED }))
            .child(label.into())
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(|style| {
                        style.bg(rgb(if accent {
                            t::ACCENT_HOVER
                        } else {
                            t::CONTROL_HOVER
                        }))
                    })
                    .focus(|style| style.border_color(rgb(t::FOCUS)))
                    .on_click(cx.listener(move |this, _, _, cx| this.ui_action(action, cx)))
                    .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.ui_action(action, cx);
                            cx.stop_propagation();
                        }
                    }))
            })
    }
    fn navigation(&self, width: f32, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let edit = self.editable();
        let mut scenes = column();
        for (index, scene) in self.settings.scenes.iter().enumerate() {
            scenes = scenes.child(
                div()
                    .id(("scene-row", index))
                    .bg(rgb(if index == self.settings.active_scene {
                        t::SELECTED
                    } else {
                        t::SURFACE
                    }))
                    .rounded(px(t::RADIUS))
                    .child(self.control(
                        scene.name.clone(),
                        Action::Scene(index),
                        edit,
                        index == self.settings.active_scene,
                        cx,
                    )),
            );
        }
        let mut sources = column();
        if let Some(scene) = self.settings.scenes.get(self.settings.active_scene) {
            for (index, source) in scene.overlays.iter().enumerate().rev() {
                let state = format!(
                    "{}{}",
                    if source.visible { "" } else { " · Oculta" },
                    if source.locked { " · Bloqueada" } else { "" }
                );
                sources = sources.child(self.control(
                    format!("{}{state}", overlay_label(&source.kind)),
                    Action::Source(index + 1),
                    true,
                    self.selected_source() == Some(index + 1),
                    cx,
                ));
            }
            if scene.primary_present {
                sources = sources.child(self.control(
                    format!(
                        "{}{}{}",
                        target_label(self.settings.active_target()),
                        if scene.primary_visible {
                            ""
                        } else {
                            " · Oculta"
                        },
                        if scene.primary_locked {
                            " · Bloqueada"
                        } else {
                            ""
                        }
                    ),
                    Action::Source(0),
                    true,
                    self.selected_source() == Some(0),
                    cx,
                ));
            } else {
                sources = sources.child(muted("Sin fondo · lienzo negro 1280 × 720"));
            }
        }
        div().id("navigation").w(px(width)).h_full().flex_shrink_0().bg(rgb(t::SURFACE)).border_r_1().border_color(rgb(t::BORDER))
            .overflow_y_scroll().p(px(t::PAD)).child(column()
                .child(row().child(title("Escenas")).child(muted(self.settings.scenes.len().to_string())))
                .child(scenes).child(self.control("+ Nueva escena",Action::NewScene,edit,false,cx))
                .child(self.control("Siguiente escena",Action::NextScene,edit,false,cx))
                .when(edit,|panel|panel.child(muted("Nombre de la escena")).child(self.editor.name.clone()))
                .child(self.control("Renombrar",Action::Edit(Edit::Rename),edit,false,cx))
                .child(self.control("Duplicar escena",Action::Edit(Edit::Duplicate),edit,false,cx))
                .child(self.control("Eliminar escena",Action::Edit(Edit::Delete),edit && self.settings.scenes.len()>1,false,cx))
                .child(div().h(px(t::GAP))).child(title("Fuentes")).child(sources)
                .child(row().flex_wrap().child(self.control("+ Imagen",Action::Begin(AddKind::Image),edit,false,cx)).child(self.control("+ Texto",Action::Begin(AddKind::Text),edit,false,cx)))
                .child(self.control("Elegir pantalla",Action::Screens,edit,false,cx))
                .child(muted("Las capas superiores tapan a las inferiores. La fuente principal siempre es el fondo.")))
    }
    fn inspector(&self, available_width: f32, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let edit = self.editable();
        let mut content = column();
        match self.workspace.tab {
            InspectorTab::Source => {
                content = content.child(title("Propiedades de la fuente"));
                content = content.child(self.source_controls(cx)).child(self.control(
                    "Elegir pantalla como fondo",
                    Action::Screens,
                    edit,
                    false,
                    cx,
                ));
                if self.show_screens {
                    if self.screens.is_empty() {
                        content = content.child(muted(if self.detecting_devices {
                            "Comprobando pantallas…"
                        } else {
                            "No se encontraron pantallas"
                        }));
                    }
                    for (index, screen) in self.screens.iter().enumerate() {
                        content = content.child(self.control(
                            target_label(screen),
                            Action::Screen(index),
                            edit,
                            false,
                            cx,
                        ));
                    }
                }
                if let Some(device) = self.quality_device() {
                    let quality = self
                        .settings
                        .camera_modes
                        .get(device)
                        .map(CameraMode::label)
                        .unwrap_or_else(|| "Automática".into());
                    content = content
                        .child(muted(format!("Cámara seleccionada: {device} · {quality}")))
                        .child(self.control(
                            if self.probing_camera {
                                "Consultando modos…"
                            } else {
                                "Elegir calidad"
                            },
                            Action::Quality,
                            edit && !self.selected_locked()
                                && self.ffmpeg_path.is_some()
                                && self.devices.cameras.iter().any(|name| name == device),
                            false,
                            cx,
                        ));
                }
                if let Some((_, modes)) = &self.quality_menu {
                    content = content.child(self.control(
                        "Automática",
                        Action::Mode(0),
                        edit && !self.selected_locked(),
                        false,
                        cx,
                    ));
                    for (index, mode) in modes.iter().enumerate() {
                        content = content.child(self.control(
                            mode.label(),
                            Action::Mode(index + 1),
                            edit && !self.selected_locked(),
                            false,
                            cx,
                        ));
                    }
                }
            }
            InspectorTab::Devices => {
                content = content
                    .child(title("Dispositivos"))
                    .child(muted(if self.detecting_devices {
                        "Comprobando dispositivos…"
                    } else {
                        "Comprobación automática cada 5 segundos"
                    }))
                    .child(self.control(
                        "Volver a detectar",
                        Action::Detect,
                        !self.closing,
                        false,
                        cx,
                    ))
                    .child(muted("Cámara"))
                    .child(self.control(
                        format!(
                                "{} ▾",
                                self.devices
                                    .cameras
                                    .get(self.selected_camera)
                                    .cloned()
                                    .or_else(|| self
                                        .settings
                                        .preferred_camera
                                        .as_ref()
                                        .map(|name| format!("No disponible: {name}")))
                                    .unwrap_or_else(|| "Sin cámaras detectadas".into())
                            ),
                        Action::CameraMenu,
                        edit,
                        false,
                        cx,
                    ));
                if self.device_menu == Some(DeviceMenu::Camera) {
                    for (index, device) in self.devices.cameras.iter().enumerate() {
                        content = content.child(self.control(
                            device.clone(),
                            Action::Camera(index),
                            edit,
                            false,
                            cx,
                        ));
                    }
                }
                let camera = edit && self.devices.cameras.get(self.selected_camera).is_some();
                let removable = self.devices.cameras.get(self.selected_camera).is_some_and(|device| self.settings.scenes.get(self.settings.active_scene).is_some_and(|scene| scene.overlays.iter().any(|overlay| matches!(&overlay.kind,Overlay::Camera{device:added,..} if added == device))));
                content = content
                    .child(self.control(
                        "Usar como fuente principal",
                        Action::UseCamera,
                        camera,
                        false,
                        cx,
                    ))
                    .child(self.control("Añadir como capa", Action::AddCamera, camera, false, cx))
                    .child(self.control(
                        "Quitar capa de cámara",
                        Action::RemoveCamera,
                        edit && removable,
                        false,
                        cx,
                    ))
                    .child(muted("Entrada de audio"))
                    .child(self.control(
                        format!(
                                "{} ▾",
                                self.devices
                                    .audio
                                    .get(self.selected_audio)
                                    .cloned()
                                    .or_else(|| self
                                        .settings
                                        .preferred_audio
                                        .as_ref()
                                        .map(|name| format!("No disponible: {name}")))
                                    .unwrap_or_else(|| "Sin entradas detectadas".into())
                            ),
                        Action::AudioMenu,
                        edit,
                        false,
                        cx,
                    ));
                if self.device_menu == Some(DeviceMenu::Microphone) {
                    for (index, device) in self.devices.audio.iter().enumerate() {
                        content = content.child(self.control(
                            device.clone(),
                            Action::Audio(index),
                            edit,
                            false,
                            cx,
                        ));
                    }
                }
                let audio = edit && self.devices.audio.get(self.selected_audio).is_some();
                content = content
                    .child(self.control("Añadir entrada", Action::AddAudio, audio, false, cx))
                    .child(
                        self.control(
                            "Quitar entrada seleccionada",
                            Action::RemoveAudio,
                            edit && self
                                .devices
                                .audio
                                .get(self.selected_audio)
                                .or(self.settings.preferred_audio.as_ref())
                                .is_some_and(|name| self.settings.audio_devices.contains(name)),
                            false,
                            cx,
                        ),
                    );
                for (index, name) in self.settings.audio_devices.iter().enumerate() {
                    content = content
                        .child(muted(format!(
                            "Entrada añadida: {name}{}",
                            if self.devices_checked && !self.devices.audio.contains(name) {
                                " · No disponible"
                            } else {
                                ""
                            }
                        )))
                        .child(self.control(
                            "Quitar esta entrada",
                            Action::RemoveConfiguredAudio(index),
                            edit,
                            false,
                            cx,
                        ));
                }
            }
            InspectorTab::Streaming => {
                content = content
                    .child(title("Emisión en directo"))
                    .child(muted("Servidor RTMP / RTMPS"));
                if edit {
                    content = content
                        .child(self.stream_server.clone())
                        .child(muted("Clave de emisión"))
                        .child(self.stream_key.clone());
                } else {
                    content = content.child(muted(if self.config.is_blocked() {
                        "Resuelve el aviso de configuración antes de editar."
                    } else {
                        "Detén la captura para editar el servidor y la clave."
                    }));
                }
                content = content
                    .child(self.control(
                        "Guardar configuración",
                        Action::SaveStream,
                        edit,
                        true,
                        cx,
                    ))
                    .child(muted(
                        "La clave permanece enmascarada y se protege con Windows al guardar.",
                    ));
            }
        }
        let width = inspector_width(available_width, self.settings.layout.sidebar_width);
        div()
            .id("inspector")
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(t::SURFACE))
            .border_l_1()
            .border_color(rgb(t::BORDER))
            .flex()
            .flex_col()
            .child(
                row()
                    .p(px(t::PAD))
                    .flex_wrap()
                    .child(self.control(
                        "Fuente",
                        Action::Tab(InspectorTab::Source),
                        true,
                        self.workspace.tab == InspectorTab::Source,
                        cx,
                    ))
                    .child(self.control(
                        "Dispositivos",
                        Action::Tab(InspectorTab::Devices),
                        true,
                        self.workspace.tab == InspectorTab::Devices,
                        cx,
                    ))
                    .child(self.control(
                        "Emisión",
                        Action::Tab(InspectorTab::Streaming),
                        true,
                        self.workspace.tab == InspectorTab::Streaming,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(t::PAD))
                    .child(content),
            )
    }
    fn mixer(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let edit = self.editable();
        div().id("mixer").flex_1().min_w_0().overflow_y_scroll().p(px(t::PAD)).child(column()
            .child(title("Mezclador de audio"))
            .child(muted(if self.settings.audio_devices.is_empty() {"No hay micrófonos añadidos".into()} else {self.settings.audio_devices.join(" · ")}))
            .child(row().flex_wrap()
                .child(self.control(if self.settings.pc_audio_enabled {"Audio del PC: sí"} else {"Audio del PC: no"},Action::PcAudio,edit,false,cx))
                .child(self.control(if self.settings.audio_enabled {"Micrófonos: sí"} else {"Micrófonos: no"},Action::Microphones,edit,false,cx))
                .child(self.control(if self.settings.audio_muted {"Activar audio"} else {"Silenciar todo"},Action::Mute,edit,false,cx)))
            .child(row().child(muted(format!("Ganancia global · {:.0}%",self.settings.audio_gain*100.)))
                .child(self.control("−",Action::GainDown,edit && self.settings.audio_gain>0.,false,cx))
                .child(self.control("+",Action::GainUp,edit && self.settings.audio_gain<2.,false,cx)))
             .child(muted("Mute y ganancia GLOBAL de la mezcla · se aplican al iniciar la siguiente captura, no en vivo."))
            .when(self.recorder.is_some(),|panel| {
                let Some(monitor)=&self.audio_monitor else {return panel.child(muted("Sin entradas de audio activas"));};
                let (labels,pc)={let Ok(monitor)=monitor.try_lock() else {return panel.child(muted("Actualizando observaciones de audio…"));};(monitor.labels(std::time::Instant::now()),monitor.pc.clone())};
                let panel=panel.children(labels.into_iter().map(muted));
                if !self.settings.pc_audio_enabled {return panel.child(muted("Micrófonos: detección de silencio, sin medidor numérico por pista"));}
                let packet=match pc.last_packet {
                    None=>"PC: sin paquetes WASAPI; se envía silencio de continuidad".into(),
                    Some(time) if time.elapsed()>std::time::Duration::from_secs(1)=>"PC: no llegan paquetes WASAPI recientes; se envía silencio de continuidad".into(),
                    Some(_)=>match pc.peak {Some(peak) if peak>0.=>format!("PC: pico {:.1} dBFS · antes del mute/mezcla",20.*peak.log10()),Some(_)=>"PC: silencio digital medido · antes del mute/mezcla".into(),None=>"PC: nivel no disponible para estas muestras".into()}
                };
                panel.child(muted(packet)).child(muted(format!("PC: {} frames de continuidad; {} tardíos; {} solapados; {} discontinuidades; cola {} frames de audio",pc.gaps,pc.late,pc.overlaps,pc.discontinuities,pc.queued)))
            }))
    }
}
impl Render for CaptureApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.focused(cx).is_none() {
            window.focus(&self.workspace_focus, cx);
        }
        let width = f32::from(window.viewport_size().width);
        let height = f32::from(window.viewport_size().height);
        let responsive = layout(width, height, &self.workspace);

        let running = self.recorder.is_some();
        let ready = self.editable() && self.ffmpeg_path.is_some();
        let scene = self
            .settings
            .scenes
            .get(self.settings.active_scene)
            .map(|scene| scene.name.clone())
            .unwrap_or_else(|| "Sin escena".into());
        let activity = if self.closing {
            "Cerrando…"
        } else if self.config.is_blocked() {
            "Revisar configuración"
        } else {
            self.output_state.label()
        };
        let color = if self.output_state.error.is_some() || self.config.is_blocked() {
            t::ERROR
        } else if self.closing {
            t::WARNING
        } else if running {
            t::WARNING
        } else if self.preview_image.is_some() {
            t::SUCCESS
        } else {
            t::TEXT_MUTED
        };
        let mut preview = column().flex_1().min_h_0().p(px(t::PAD))
            .child(row().child(title("Previsualización")).child(div().flex_1()).child(muted(scene.clone())))
            .child(div().flex_1().min_h_0().w_full().bg(rgb(t::PREVIEW)).border_1().border_color(rgb(t::ACCENT)).rounded(px(t::RADIUS))
                .flex().items_center().justify_center()
                .when_some(self.preview_image.clone(),|area,image| area.child(img(image).size_full().object_fit(ObjectFit::Contain)))
                .when(self.preview_image.is_none(),|area| area.child(column().p(px(t::LARGE_PAD)).child(title("La escena aparecerá aquí")).child(muted("Añade fuentes a la escena. Consulta los avisos de la barra inferior.")))))
            .child(row().flex_wrap().child(muted(if self.settings.scenes.get(self.settings.active_scene).is_some_and(|scene|scene.primary_present && scene.primary_visible) {target_label(self.settings.active_target())} else {"Lienzo negro · 1280 × 720".into()})).child(div().flex_1())
                .child(self.control("Actualizar vista",Action::Refresh,ready,false,cx)));
        // Keep the preview flex container independent of secondary panel widths.
        preview = preview.min_w(px(t::PREVIEW_MIN));
        let mut center = row().gap_0().flex_1().min_h_0().items_stretch();
        if responsive.navigation {
            center = center.child(self.navigation(responsive.navigation_width, cx));
        }
        center = center.child(preview);
        if responsive.inspector {
            center = center
                .child(
                    div()
                        .w(px(t::HANDLE))
                        .flex_shrink_0()
                        .bg(rgb(t::BORDER))
                        .cursor(gpui::CursorStyle::ResizeLeftRight)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                                this.resize = Some(ResizePanel {
                                    origin: event.position,
                                    initial: this
                                        .settings
                                        .layout
                                        .sidebar_width
                                        .clamp(t::INSPECTOR_MIN, t::INSPECTOR_MAX),
                                });
                                cx.stop_propagation();
                            }),
                        ),
                )
                .child(self.inspector(width, cx));
        }
        let output = div()
            .id("output")
            .h_full()
            .overflow_y_scroll()
            .w(if width >= t::COMPACT_BREAKPOINT {
                px(t::OUTPUT_WIDTH)
            } else {
                px(width)
            })
            .max_w_full()
            .flex_shrink_0()
            .p(px(t::PAD))
            .child(
                column()
                    .child(row().child(title("Salida")).child(muted(format!(
                        "{} · tasa configurada: {}",
                        self.settings.recording_format, self.settings.video_bitrate
                    ))))
                    .child(
                        row()
                            .flex_wrap()
                            .when(running, |controls| {
                                controls.child(self.control(
                                    "■ Detener captura",
                                    Action::Stop,
                                    !self.closing,
                                    true,
                                    cx,
                                ))
                            })
                            .when(!running, |controls| {
                                controls
                                    .child(self.control(
                                        "● Iniciar grabación",
                                        Action::Record,
                                        ready,
                                        true,
                                        cx,
                                    ))
                                    .child(self.control(
                                        "Emitir en directo",
                                        Action::Stream,
                                        ready,
                                        false,
                                        cx,
                                    ))
                            }),
                    )
                    .child(muted(config::redact(
                        &if running {
                            self.output.to_string()
                        } else {
                            self.config
                                .recording_dir(&self.settings)
                                .display()
                                .to_string()
                        },
                        &self.settings.stream_url,
                    ))),
            );
        let mut status = config::status_message(
            self.config_message.as_deref(),
            &self.status,
            &self.settings.stream_url,
        );
        if let Some(error) = &self.output_state.error {
            if !status.contains(error) {
                status.push_str(&format!(" · {error}"));
            }
        }
        let warnings = if self.devices_checked {
            crate::devices::availability_warnings(
                &self.settings,
                &self.devices,
                &self.screens,
                &self.missing_images,
            )
        } else {
            vec![]
        };
        if let Some(error) = &self.device_error {
            status.push_str(&format!(" · {error}"));
        }
        if !warnings.is_empty() {
            status.push_str(&format!(" · {}", warnings.join(" · ")));
        }
        let status = config::redact(&status, &self.settings.stream_url);
        let error = self
            .config_message
            .as_ref()
            .is_some_and(|message| !message.starts_with("Configuración importada"))
            || self.output_state.error.is_some()
            || status.to_lowercase().contains("error")
            || self.device_error.is_some()
            || !warnings.is_empty();
        div()
            .id("workspace")
            .track_focus(&self.workspace_focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(t::BACKGROUND))
            .text_color(rgb(t::TEXT))
            .font_family(t::FONT)
            .text_size(px(t::BODY))
            .line_height(px(t::LINE))
            .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab" {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx)
                    } else {
                        window.focus_next(cx)
                    }
                    cx.stop_propagation();
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if let Some(resize) = &this.resize {
                    this.settings.layout.sidebar_width = (resize.initial
                        + f32::from(resize.origin.x - event.position.x))
                    .clamp(t::INSPECTOR_MIN, t::INSPECTOR_MAX);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_panel_resize(cx)),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_panel_resize(cx)),
            )
            .child(
                row()
                    .flex_wrap()
                    .min_h(px(t::HEADER_HEIGHT))
                    .flex_shrink_0()
                    .px(px(t::PAD))
                    .py(px(t::GAP))
                    .border_b_1()
                    .border_color(rgb(t::BORDER))
                    .child(title("ESTUDIO"))
                    .child(self.control(
                        if responsive.navigation {
                            "Ocultar escenas"
                        } else {
                            "Escenas"
                        },
                        Action::Navigation {
                            visible: !responsive.navigation,
                            compact: width < t::WIDE_BREAKPOINT,
                        },
                        true,
                        false,
                        cx,
                    ))
                    .child(div().flex_1())
                    .when(width >= t::COMPACT_BREAKPOINT, |bar| {
                        bar.child(div().text_color(rgb(color)).child(activity))
                    })
                    .child(self.control(
                        if responsive.mixer {
                            "Plegar audio"
                        } else {
                            "Audio"
                        },
                        Action::Mixer(!responsive.mixer),
                        true,
                        false,
                        cx,
                    ))
                    .child(self.control(
                        if responsive.inspector {
                            "Ocultar inspector"
                        } else {
                            "Inspector"
                        },
                        Action::Inspector(!responsive.inspector),
                        true,
                        false,
                        cx,
                    )),
            )
            .child(center)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .h(px(if responsive.mixer {
                        t::BOTTOM_HEIGHT
                    } else if responsive.mixer {
                        (t::BOTTOM_HEIGHT + t::BOTTOM_COMPACT).min(height * 0.4)
                    } else {
                        t::BOTTOM_COMPACT
                    }))
                    .flex_shrink_0()
                    .bg(rgb(t::SURFACE))
                    .border_t_1()
                    .border_color(rgb(t::BORDER))
                    .when(responsive.mixer, |area| area.child(self.mixer(cx)))
                    .child(output),
            )
            .child(
                div()
                    .id("status")
                    .min_h(px(t::FOOTER_MIN))
                    .max_h(px(if height < 650. {
                        t::FOOTER_COMPACT_MAX
                    } else {
                        t::FOOTER_MAX
                    }))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .px(px(t::PAD))
                    .py(px(t::GAP))
                    .bg(rgb(if error {
                        t::ERROR_SURFACE
                    } else {
                        t::BACKGROUND
                    }))
                    .text_color(rgb(if error { t::ERROR } else { t::TEXT_SECONDARY }))
                    .child(status)
                    .when(self.output_state.error.is_some(), |panel| {
                        panel.child(self.control(
                            "Descartar aviso de salida",
                            Action::DismissOutputError,
                            true,
                            false,
                            cx,
                        ))
                    }),
            )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_workspace_preserves_three_columns() {
        let value = layout(1600., 1000., &WorkspaceState::default());
        assert!(value.navigation && value.inspector && value.mixer);
        assert!(1600. - value.navigation_width - t::INSPECTOR_MAX - t::HANDLE >= t::PREVIEW_MIN);
    }
    #[test]
    fn smaller_workspace_prioritizes_preview() {
        let value = layout(1000., 720., &WorkspaceState::default());
        assert!(value.navigation && !value.inspector && !value.mixer);
        assert!(1000. - value.navigation_width >= t::PREVIEW_MIN);
    }
    #[test]
    fn narrow_workspace_never_opens_both_sidebars() {
        let mut state = WorkspaceState::default();
        state.inspector = Some(true);
        let value = layout(640., 480., &state);
        assert!(!value.navigation && value.inspector);
        let inspector = inspector_width(640., 360.);
        assert!(inspector >= t::INSPECTOR_MIN);
        assert!(640. - inspector - t::HANDLE >= t::PREVIEW_MIN);
    }
    #[test]
    fn panels_can_be_explicitly_collapsed() {
        let state = WorkspaceState {
            navigation_hidden: true,
            inspector: Some(false),
            mixer: Some(false),
            ..Default::default()
        };
        let value = layout(1600., 1000., &state);
        assert!(!value.navigation && !value.inspector && !value.mixer);
    }
    #[test]
    fn resizing_inspector_cannot_consume_the_preview_at_supported_widths() {
        for width in [640., 800., 1000., 1180., 1600.] {
            for configured in [100., 248., 360., 1000.] {
                let inspector = inspector_width(width, configured);
                assert!(inspector >= t::INSPECTOR_MIN);
                assert!(inspector <= t::INSPECTOR_MAX);
                assert!(width - inspector - t::HANDLE >= t::PREVIEW_MIN);
            }
        }
    }
}
impl CaptureApp {
    fn source_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        let edit = self.editable();
        let scene = self.settings.scenes.get(self.settings.active_scene);
        let index = self.selected_source();
        let source = index
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| scene.and_then(|s| s.overlays.get(i)));
        let locked = scene
            .zip(index)
            .is_some_and(|(scene, index)| scene.locked(index));
        let visible = scene
            .zip(index)
            .is_some_and(|(scene, index)| scene.visible(index));
        let mut content = column();
        if self.recorder.is_some() {
            content=content.child(muted("Detén la captura, edita y vuelve a iniciar. FFmpeg no aplica estos cambios en caliente."));
        }
        if let Some(kind) = self.editor.adding {
            content = content.child(title(match kind {
                AddKind::Image => "Añadir imagen",
                AddKind::Text => "Añadir texto",
            }));
        } else if let Some(source) = source {
            content = content.child(overlay_label(&source.kind));
        } else if index == Some(0) {
            content=content.child(target_label(self.settings.active_target())).child(muted("Fondo de la composición. Selecciona la pantalla o cámara desde sus controles; sus dimensiones de captura no se editan aquí."));
        } else {
            content = content.child(muted("Selecciona una fuente o añade una imagen o texto."));
        }
        if index.is_some() && self.editor.adding.is_none() {
            content = content
                .child(
                    row()
                        .flex_wrap()
                        .child(self.control(
                            if visible { "Ocultar" } else { "Mostrar" },
                            Action::Edit(Edit::Visibility),
                            edit,
                            false,
                            cx,
                        ))
                        .child(self.control(
                            if locked { "Desbloquear" } else { "Bloquear" },
                            Action::Edit(Edit::Lock),
                            edit,
                            false,
                            cx,
                        )),
                )
                .child(
                    row()
                        .flex_wrap()
                        .child(self.control(
                            "Subir capa",
                            Action::Edit(Edit::Move(1)),
                            edit && !locked
                                && index.is_some_and(|i| {
                                    i > 0
                                        && scene.is_some_and(|s| {
                                            i < s.overlays.len() && !s.locked(i + 1)
                                        })
                                }),
                            false,
                            cx,
                        ))
                        .child(self.control(
                            "Bajar capa",
                            Action::Edit(Edit::Move(-1)),
                            edit && !locked
                                && index.is_some_and(|i| {
                                    i > 1 && scene.is_some_and(|s| !s.locked(i - 1))
                                }),
                            false,
                            cx,
                        )),
                )
                .child(self.control(
                    "Quitar fuente",
                    Action::Edit(Edit::Remove),
                    edit && !locked,
                    false,
                    cx,
                ));
        }
        if locked && self.editor.adding.is_none() {
            content = content.child(muted(
                "Fuente bloqueada: desbloquéala para editar, ordenar o quitar.",
            ));
        }
        let editable = edit && (!locked || self.editor.adding.is_some());
        if editable && (source.is_some() || self.editor.adding.is_some()) {
            let image = self.editor.adding == Some(AddKind::Image)
                || self.editor.adding.is_none()
                    && source.is_some_and(|s| matches!(s.kind, Overlay::Image { .. }));
            let text = self.editor.adding == Some(AddKind::Text)
                || self.editor.adding.is_none()
                    && source.is_some_and(|s| matches!(s.kind, Overlay::Text { .. }));
            if image {
                content = content
                    .child(muted("Archivo de imagen"))
                    .child(self.editor.path.clone())
                    .child(self.control("Elegir archivo…", Action::PickImage, true, false, cx));
            }
            if text {
                content = content
                    .child(muted("Texto en la composición"))
                    .child(self.editor.text.clone())
                    .child(muted("Tamaño de letra (px)"))
                    .child(self.editor.font.clone());
            }
            content = content
                .child(muted("Posición X (px)"))
                .child(self.editor.x.clone())
                .child(muted("Posición Y (px)"))
                .child(self.editor.y.clone());
            if !text {
                content = content
                    .child(muted(if image {
                        "Ancho y alto (px); ambos vacíos conservan el tamaño original"
                    } else {
                        "Ancho y alto de la capa (px)"
                    }))
                    .child(self.editor.width.clone())
                    .child(self.editor.height.clone());
            }
            content = content.child(
                row()
                    .flex_wrap()
                    .child(self.control(
                        if self.editor.adding.is_some() {
                            "Añadir fuente"
                        } else {
                            "Aplicar cambios"
                        },
                        Action::Edit(Edit::Apply),
                        true,
                        true,
                        cx,
                    ))
                    .child(self.control("Cancelar edición", Action::CancelEdit, true, false, cx)),
            );
        }
        content
    }
}
