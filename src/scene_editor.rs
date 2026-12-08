use crate::{
    CaptureApp,
    config::Settings,
    scenes::{self, Dimensions, Overlay},
    text_input::TextInput,
};
use gpui::{App, AppContext, Context, Entity};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT_DRAFT: AtomicU64 = AtomicU64::new(1);
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AddKind {
    Image,
    Text,
}
pub(crate) struct Editor {
    pub revision: u64,
    pub name: Entity<TextInput>,
    pub text: Entity<TextInput>,
    pub path: Entity<TextInput>,
    pub x: Entity<TextInput>,
    pub y: Entity<TextInput>,
    pub width: Entity<TextInput>,
    pub height: Entity<TextInput>,
    pub font: Entity<TextInput>,
    pub adding: Option<AddKind>,
}
impl Editor {
    pub fn new(settings: &Settings, cx: &mut App) -> Self {
        let scene = settings.scenes.get(settings.active_scene);
        let selected = scene.and_then(|scene| {
            scene
                .selected()
                .and_then(|i| i.checked_sub(1))
                .and_then(|i| scene.overlays.get(i))
        });
        let (mut text, mut path, mut x, mut y, mut width, mut height, mut font) = (
            String::new(),
            String::new(),
            0,
            0,
            String::new(),
            String::new(),
            "36".to_owned(),
        );
        if let Some(source) = selected {
            match &source.kind {
                Overlay::Image {
                    path: p,
                    x: a,
                    y: b,
                } => {
                    path = p.to_string_lossy().to_string();
                    x = *a;
                    y = *b;
                    if let Some(size) = &source.dimensions {
                        width = size.width.to_string();
                        height = size.height.to_string();
                    }
                }
                Overlay::Text {
                    text: t,
                    x: a,
                    y: b,
                    size,
                } => {
                    text = t.clone();
                    x = *a;
                    y = *b;
                    font = size.to_string();
                }
                Overlay::Camera {
                    x: a,
                    y: b,
                    width: w,
                    height: h,
                    ..
                } => {
                    x = *a;
                    y = *b;
                    width = w.to_string();
                    height = h.to_string();
                }
            }
        }
        fn field(value: String, placeholder: &str, cx: &mut App) -> Entity<TextInput> {
            cx.new(|cx| TextInput::new(value, placeholder, false, cx))
        }
        Self {
            revision: NEXT_DRAFT.fetch_add(1, Ordering::Relaxed),
            name: field(
                scene.map(|s| s.name.clone()).unwrap_or_default(),
                "Nombre de escena",
                cx,
            ),
            text: field(text, "Texto que aparecerá en el vídeo", cx),
            path: field(path, "Ruta de la imagen", cx),
            x: field(x.to_string(), "X", cx),
            y: field(y.to_string(), "Y", cx),
            width: field(width, "Ancho; vacío = original", cx),
            height: field(height, "Alto; vacío = original", cx),
            font: field(font, "Tamaño del texto", cx),
            adding: None,
        }
    }
    pub fn begin(&mut self, kind: AddKind, cx: &mut App) {
        self.adding = Some(kind);
        self.revision = NEXT_DRAFT.fetch_add(1, Ordering::Relaxed);
        for (field, value) in [
            (&self.text, ""),
            (&self.path, ""),
            (&self.x, "32"),
            (&self.y, "32"),
            (&self.width, ""),
            (&self.height, ""),
            (&self.font, "36"),
        ] {
            field.update(cx, |field, cx| field.set_content(value.to_owned(), cx));
        }
    }
    pub fn parse(
        &self,
        existing: Option<&Overlay>,
        cx: &App,
    ) -> Result<(Overlay, Option<Dimensions>), String> {
        fn number<T: std::str::FromStr>(
            field: &Entity<TextInput>,
            label: &str,
            cx: &App,
        ) -> Result<T, String> {
            field
                .read(cx)
                .content
                .trim()
                .parse()
                .map_err(|_| format!("Introduce un número válido para {label}"))
        }
        let x = number(&self.x, "X", cx)?;
        let y = number(&self.y, "Y", cx)?;
        let image = self.adding == Some(AddKind::Image)
            || self.adding.is_none() && matches!(existing, Some(Overlay::Image { .. }));
        let text = self.adding == Some(AddKind::Text)
            || self.adding.is_none() && matches!(existing, Some(Overlay::Text { .. }));
        if image {
            let path = PathBuf::from(self.path.read(cx).content.trim());
            validate_image_path(&path)?;
            let empty = self.width.read(cx).content.trim().is_empty()
                && self.height.read(cx).content.trim().is_empty();
            let dimensions = if empty {
                None
            } else {
                Some(Dimensions {
                    width: number(&self.width, "ancho", cx)?,
                    height: number(&self.height, "alto", cx)?,
                })
            };
            let size = dimensions
                .as_ref()
                .map(|s| (s.width, s.height))
                .unwrap_or((2, 2));
            scenes::validate_geometry(x, y, size.0, size.1)?;
            Ok((Overlay::Image { path, x, y }, dimensions))
        } else if text {
            let text = self.text.read(cx).content.to_string();
            let size = number(&self.font, "tamaño de texto", cx)?;
            scenes::validate_text(&text, size)?;
            scenes::validate_geometry(x, y, 2, 2)?;
            Ok((Overlay::Text { text, x, y, size }, None))
        } else if let Some(Overlay::Camera { device, .. }) = existing {
            let width = number(&self.width, "ancho", cx)?;
            let height = number(&self.height, "alto", cx)?;
            scenes::validate_geometry(x, y, width, height)?;
            Ok((
                Overlay::Camera {
                    device: device.clone(),
                    x,
                    y,
                    width,
                    height,
                },
                None,
            ))
        } else {
            Err("Selecciona una capa para editarla".into())
        }
    }
}
pub fn validate_image_path(path: &std::path::Path) -> Result<(), String> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "webp" | "gif" | "tif" | "tiff"
    ) {
        Ok(())
    } else {
        Err("Elige una imagen PNG, JPEG, BMP, WebP, GIF o TIFF".into())
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum Edit {
    Rename,
    Duplicate,
    Delete,
    Remove,
    Move(isize),
    Visibility,
    Lock,
    Apply,
}
impl CaptureApp {
    pub(crate) fn selected_source(&self) -> Option<usize> {
        self.settings
            .scenes
            .get(self.settings.active_scene)
            .and_then(|scene| scene.selected())
    }
    pub(crate) fn selected_locked(&self) -> bool {
        self.selected_source()
            .is_some_and(|index| self.settings.scenes[self.settings.active_scene].locked(index))
    }
    pub(crate) fn reload_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = Editor::new(&self.settings, cx);
        self.quality_menu = None;
    }
    pub(crate) fn edit_scene(&mut self, edit: Edit, cx: &mut Context<Self>) {
        if !self.editable() {
            self.status =
                "Detén la captura y vuelve a iniciarla para aplicar cambios de escena o fuente"
                    .into();
            cx.notify();
            return;
        }
        let previous = self.settings.clone();
        let result = (|| -> Result<(), String> {
            let active = self.settings.active_scene;
            match edit {
                Edit::Rename => scenes::rename_scene(
                    &mut self.settings.scenes,
                    active,
                    &self.editor.name.read(cx).content,
                )?,
                Edit::Duplicate => {
                    self.settings.active_scene = scenes::duplicate_scene(
                        &mut self.settings.scenes,
                        active,
                        &self.settings.target,
                    )?
                }
                Edit::Delete => {
                    self.settings.active_scene =
                        scenes::delete_scene(&mut self.settings.scenes, active)?
                }
                Edit::Apply => {
                    let existing = self
                        .selected_source()
                        .and_then(|i| i.checked_sub(1))
                        .and_then(|i| self.settings.scenes[active].overlays.get(i))
                        .map(|source| &source.kind);
                    let (kind, dimensions) = self.editor.parse(existing, cx)?;
                    let selected = self.selected_source();
                    let scene = &mut self.settings.scenes[active];
                    if self.editor.adding.is_some() {
                        scene.add(kind);
                        scene.overlays.last_mut().unwrap().dimensions = dimensions;
                    } else {
                        let index = selected.ok_or("Selecciona una fuente")?;
                        scene.replace_source(index, kind, dimensions)?;
                    }
                }
                _ => {
                    let index = self.selected_source().ok_or("Selecciona una fuente")?;
                    let scene = &mut self.settings.scenes[active];
                    match edit {
                        Edit::Remove => scene.remove(index)?,
                        Edit::Move(delta) => scene.move_source(index, delta)?,
                        Edit::Visibility => scene.toggle_visible(index)?,
                        Edit::Lock => scene.toggle_lock(index)?,
                        _ => unreachable!(),
                    }
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => self.commit_scene_edit(previous, cx),
            Err(error) => {
                self.settings = previous;
                self.status = error.into();
                cx.notify();
            }
        }
    }
    pub(crate) fn commit_scene_edit(&mut self, previous: Settings, cx: &mut Context<Self>) {
        let before = crate::ffmpeg::build_ffmpeg_args(
            &self.config.capture_settings(&previous),
            None,
            true,
            None,
        );
        let after = crate::ffmpeg::build_ffmpeg_args(
            &self.config.capture_settings(&self.settings),
            None,
            true,
            None,
        );
        let composition_changed = before != after;
        if let Err(error) = self.save_settings() {
            self.settings = previous;
            self.status = format!("No se aplicaron los cambios: {error}").into();
        } else {
            self.reload_editor(cx);
            if composition_changed {
                self.stop_preview(cx);
                self.start_preview(cx);
            }
            self.status = if composition_changed {
                "Escena guardada; la previsualización se reinicia con los cambios"
            } else {
                "Cambios guardados"
            }
            .into();
            self.detect_devices(cx);
        }
        cx.notify();
    }
    pub(crate) fn choose_image(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let selection = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Seleccionar imagen para la escena".into()),
        });
        // A late picker result must not modify another scene or an already-started capture.
        let active = self.settings.active_scene;
        let revision = self.editor.revision;
        let source = self.selected_source();
        let adding = self.editor.adding;
        self.image_picker = Some(cx.spawn(async move |this, cx| {
            let result = selection.await;
            let _ = this.update(cx, |this, cx| {
                if !this.editable()
                    || this.editor.revision != revision
                    || this.settings.active_scene != active
                    || this.selected_source() != source
                    || this.editor.adding != adding
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            match validate_image_path(path) {
                                Ok(()) => this.editor.path.update(cx, |input, cx| {
                                    input.set_content(path.to_string_lossy().to_string(), cx)
                                }),
                                Err(error) => this.status = error.into(),
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => this.status = "No se pudo abrir el selector de imágenes".into(),
                }
                cx.notify();
            });
        }));
    }
}
