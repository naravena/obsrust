//! Stable paths, non-destructive migration and protected, atomic persistence.
use crate::{
    devices::CameraMode,
    scenes::{CaptureTarget, Overlay, Scene},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutputMode {
    Recording,
    Streaming,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preferred_camera: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preferred_audio: Option<String>,
    #[serde(default)]
    pub(crate) camera_modes: std::collections::BTreeMap<String, CameraMode>,
    pub(crate) output_dir: PathBuf,
    pub(crate) fps: u32,
    pub(crate) target: CaptureTarget,
    #[serde(default)]
    pub(crate) pc_audio_enabled: bool,
    pub(crate) audio_enabled: bool,
    pub(crate) audio_devices: Vec<String>,
    pub(crate) audio_muted: bool,
    pub(crate) audio_gain: f32,
    pub(crate) video_filter: Option<String>,
    pub(crate) audio_filter: Option<String>,
    #[serde(default)]
    pub(crate) layout: LayoutSettings,
    pub(crate) stream_url: String,
    pub(crate) video_bitrate: String,
    pub(crate) recording_format: String,
    pub(crate) output_mode: OutputMode,
    pub(crate) scenes: Vec<Scene>,
    pub(crate) active_scene: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preferred_camera: None,
            preferred_audio: None,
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
                ..Scene::default()
            }],
            active_scene: 0,
        }
    }
}

impl Settings {
    pub(crate) fn active_target(&self) -> &CaptureTarget {
        crate::scenes::active_target(&self.scenes, self.active_scene, &self.target)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LayoutSettings {
    pub(crate) sidebar_width: f32,
    pub(crate) panel_heights: [f32; 5],
}
impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            sidebar_width: 360.,
            panel_heights: [165., 330., 280., 250., 290.],
        }
    }
}

const NAME: &str = "capture-config.json";
const META: &str = "_rust_capture_storage";
const PROTECTED: &str = "dpapi:v1:";
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub struct LoadedConfig {
    pub settings: Settings,
    pub store: ConfigStore,
    pub message: Option<String>,
}

pub struct ConfigStore {
    pub path: PathBuf,
    base: PathBuf,
    document: Value,
    expected: Option<Vec<u8>>,
    blocked: Option<String>,
}

impl ConfigStore {
    pub fn load_default() -> LoadedConfig {
        let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|path| !path.is_empty()) else {
            return Self::failed(
                PathBuf::new(),
                "Windows no ha proporcionado LOCALAPPDATA; no se guardará ninguna configuración"
                    .into(),
            );
        };
        let path = PathBuf::from(local).join("RustCapture").join(NAME);
        if !path.is_absolute() {
            return Self::failed(
                path,
                "LOCALAPPDATA no es una ruta absoluta; no se guardará ninguna configuración".into(),
            );
        }
        let mut arguments = std::env::args_os().skip(1);
        while let Some(argument) = arguments.next() {
            if argument == "--migrate-config" {
                return match arguments.next() {
                    Some(source) => Self::migrate_from(path, PathBuf::from(source)),
                    None => Self::failed(path, "Falta la ruta después de --migrate-config".into()),
                };
            }
        }
        let mut legacy = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(NAME)];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                legacy.push(parent.join(NAME));
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            legacy.push(cwd.join(NAME));
        }
        Self::load_at(path, legacy)
    }

    fn failed(path: PathBuf, message: String) -> LoadedConfig {
        LoadedConfig {
            settings: Settings::default(),
            store: Self {
                path,
                base: PathBuf::new(),
                document: json!({}),
                expected: None,
                blocked: Some(message.clone()),
            },
            message: Some(message),
        }
    }

    fn migrate_from(path: PathBuf, source: PathBuf) -> LoadedConfig {
        if path.exists() {
            return Self::failed(
                path,
                "La configuración canónica ya existe; la importación explícita no la sobrescribirá"
                    .into(),
            );
        }
        if !source.is_file() {
            return Self::failed(path, "No existe el archivo indicado en --migrate-config; no se ha creado una configuración predeterminada".into());
        }
        Self::load_at(path, vec![source])
    }

    fn load_at(path: PathBuf, candidates: Vec<PathBuf>) -> LoadedConfig {
        let mut legacy = Vec::new();
        for candidate in candidates {
            // Canonicalization also deduplicates differently-spelled copies of the same path.
            if candidate.exists() {
                let candidate = fs::canonicalize(&candidate).unwrap_or(candidate);
                if !legacy.contains(&candidate) {
                    legacy.push(candidate);
                }
            }
        }
        let stable_exists = path.exists();
        if !stable_exists && legacy.len() > 1 {
            return Self::failed(
                path.clone(),
                format!(
                    "Hay varias configuraciones antiguas: {}. No se ha modificado ninguna. Reinicia con --migrate-config y la ruta del archivo elegido para importarlo a {} conservando sus rutas.",
                    legacy
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", "),
                    path.display()
                ),
            );
        }
        let source = if stable_exists {
            Some(path.clone())
        } else {
            legacy.pop()
        };
        let bytes = match &source {
            Some(source) => match fs::read(source) {
                Ok(bytes) => Some(bytes),
                Err(error) => {
                    return Self::failed(
                        path,
                        format!(
                            "No se puede leer la configuración ({}). El archivo original se conserva",
                            error.kind()
                        ),
                    );
                }
            },
            None => None,
        };
        let mut document = match &bytes {
            Some(bytes) => match serde_json::from_slice::<Value>(bytes) {
                Ok(Value::Object(object)) => Value::Object(object),
                Ok(_) => {
                    return Self::failed(
                        path,
                        "La configuración debe ser un objeto JSON; el original se conserva".into(),
                    );
                }
                Err(error) => {
                    return Self::failed(
                        path,
                        format!(
                            "JSON de configuración inválido en línea {}, columna {}. El original se conserva; corrígelo y reinicia",
                            error.line(),
                            error.column()
                        ),
                    );
                }
            },
            None => serde_json::to_value(Settings::default()).expect("default settings serialize"),
        };
        let disk_url = document
            .get("stream_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if disk_url.starts_with("dpapi:") && !disk_url.starts_with(PROTECTED) {
            return Self::failed(
                path,
                "Versión de credencial protegida no compatible. El archivo original se conserva"
                    .into(),
            );
        }
        if disk_url.starts_with(PROTECTED) {
            match unprotect_url(&disk_url) {
                Ok(url) => document["stream_url"] = Value::String(url),
                Err(_) => return Self::failed(path, "No se puede descifrar la configuración con este usuario de Windows. El original se conserva; restaura una copia compatible o corrige la URL y reinicia".into()),
            }
        }
        let settings: Settings = match serde_json::from_value(document.clone()) {
            Ok(settings) => settings,
            Err(_) => return Self::failed(path, "La configuración tiene campos o tipos inválidos. El original se conserva; corrígelo y reinicia".into()),
        };
        // Drive-relative paths such as C:recordings depend on Windows' current
        // directory for that drive and cannot be made stable by joining a base.
        let ambiguous = |path: &Path| {
            !path.is_absolute()
                && path.components().any(|part| {
                    matches!(
                        part,
                        std::path::Component::Prefix(_) | std::path::Component::RootDir
                    )
                })
        };
        if ambiguous(&settings.output_dir)
            || settings
                .scenes
                .iter()
                .flat_map(|scene| &scene.overlays)
                .any(|overlay| matches!(&overlay.kind, Overlay::Image { path, .. } if ambiguous(path)))
        {
            return Self::failed(path, "Hay una ruta dependiente de la unidad actual. Usa una ruta absoluta o relativa sin prefijo de unidad; el archivo se conserva".into());
        }
        let base =
            match document.get(META).and_then(|meta| meta.get("paths_base")) {
                Some(Value::String(base)) if Path::new(base).is_absolute() => PathBuf::from(base),
                Some(_) => return Self::failed(
                    path,
                    "La base de rutas de la configuración no es absoluta. El original se conserva"
                        .into(),
                ),
                None => source
                    .as_deref()
                    .and_then(Path::parent)
                    .unwrap_or_else(|| path.parent().unwrap_or(Path::new("")))
                    .to_owned(),
            };
        let migrating = source.is_some() && !stable_exists;
        if !stable_exists {
            let metadata = document
                .as_object_mut()
                .expect("configuration is an object")
                .entry(META)
                .or_insert_with(|| json!({}));
            if !metadata.is_object() {
                return Self::failed(
                    path,
                    "Los metadatos de rutas no son válidos; el original se conserva".into(),
                );
            }
            merge_known(
                metadata,
                json!({"version": 1, "paths_base": base, "migrated_from": source}),
            );
        }
        let mut store = Self {
            path,
            base,
            document,
            expected: if stable_exists { bytes } else { None },
            blocked: None,
        };
        // A valid plaintext configuration is protected on its first successful load.
        // Invalid files and ambiguous legacy sources never reach this save.
        let needs_save = !stable_exists || !disk_url.starts_with(PROTECTED);
        let message = if needs_save {
            match store.save(&settings) {
                Ok(()) if migrating => Some(format!(
                    "Configuración importada a {}. Originales intactos; las rutas relativas conservan su base {}. Grabaciones: {}",
                    store.path.display(),
                    store.base.display(),
                    store.recording_dir(&settings).display()
                )),
                Ok(()) => None,
                Err(error) => Some(error),
            }
        } else {
            None
        };
        LoadedConfig {
            settings,
            store,
            message,
        }
    }

    pub fn is_blocked(&self) -> bool {
        self.blocked.is_some()
    }

    pub fn recording_dir(&self, settings: &Settings) -> PathBuf {
        self.resolve(&settings.output_dir)
    }

    fn resolve(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            path.to_owned()
        } else {
            self.base.join(path)
        }
    }

    pub fn capture_settings(&self, settings: &Settings) -> Settings {
        let mut effective = settings.clone();
        for scene in &mut effective.scenes {
            for overlay in &mut scene.overlays {
                if let Overlay::Image { path, .. } = &mut overlay.kind {
                    *path = self.resolve(path);
                }
            }
        }
        effective
    }

    pub fn save(&mut self, settings: &Settings) -> Result<(), String> {
        if let Some(error) = &self.blocked {
            return Err(error.clone());
        }
        let mut document = self.document.clone();
        let known = serde_json::to_value(settings)
            .map_err(|_| "No se pudo serializar la configuración".to_owned())?;
        // Scene/source extras travel with their model objects, never with an old array index.
        document["scenes"] = known["scenes"].clone();
        merge_known(&mut document, known);
        document["stream_url"] = Value::String(protect_url(&settings.stream_url)?);
        let bytes = serde_json::to_vec_pretty(&document)
            .map_err(|_| "No se pudo serializar la configuración".to_owned())?;
        let parent = self.path.parent().ok_or("Ruta de configuración inválida")?;
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "No se puede crear la carpeta de configuración ({})",
                error.kind()
            )
        })?;
        let _lock = save_lock(&self.path).map_err(|_| {
            "La configuración está siendo guardada por otra instancia; no se ha sobrescrito"
                .to_owned()
        })?;
        let current = match fs::read(&self.path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(format!(
                    "No se puede comprobar la configuración anterior ({})",
                    error.kind()
                ));
            }
        };
        if current != self.expected {
            return Err("La configuración cambió fuera de esta instancia. No se ha sobrescrito; revísala y reinicia".into());
        }
        atomic_write(&self.path, current.is_some(), |file| file.write_all(&bytes))
            .map_err(|error| format!("No se pudo guardar la configuración de forma segura ({}); el archivo anterior no se ha sustituido", error.kind()))?;
        self.expected = Some(bytes);
        // Keep unknown fields, but never retain the encrypted representation in runtime settings.
        document["stream_url"] = Value::String(settings.stream_url.clone());
        self.document = document;
        Ok(())
    }
}

fn merge_known(original: &mut Value, known: Value) {
    match (original, known) {
        (Value::Object(original), Value::Object(known)) => {
            for (key, value) in known {
                merge_known(original.entry(key).or_insert(Value::Null), value);
            }
        }
        (Value::Array(original), Value::Array(known)) => {
            original.truncate(known.len());
            for (index, value) in known.into_iter().enumerate() {
                if let Some(original) = original.get_mut(index) {
                    merge_known(original, value);
                } else {
                    original.push(value);
                }
            }
        }
        (original, known) => *original = known,
    }
}

fn save_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    options.open(path.with_extension("json.lock"))
}

struct Temporary {
    path: PathBuf,
    file: Option<File>,
}
impl Drop for Temporary {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.path);
    }
}

fn atomic_write(
    path: &Path,
    replacing: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let temporary_path = path.with_file_name(format!(
        ".capture-config.{}.{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    // Only own/remove a temporary after create_new succeeded. Never delete a
    // pre-existing file on a name collision, and close before cleanup on errors.
    let file = options.open(&temporary_path)?;
    let mut temporary = Temporary {
        path: temporary_path,
        file: Some(file),
    };
    let file = temporary.file.as_mut().expect("temporary file is open");
    write(file)?;
    file.sync_all()?;
    temporary.file.take();
    replace_file(&temporary.path, path, replacing)
}

#[cfg(windows)]
fn replace_file(temporary: &Path, destination: &Path, replacing: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{Win32::Storage::FileSystem::*, core::PCWSTR};
    let from: Vec<_> = temporary.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<_> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let result = unsafe {
        if replacing {
            ReplaceFileW(
                PCWSTR(to.as_ptr()),
                PCWSTR(from.as_ptr()),
                None,
                REPLACE_FILE_FLAGS(0),
                None,
                None,
            )
        } else {
            MoveFileExW(
                PCWSTR(from.as_ptr()),
                PCWSTR(to.as_ptr()),
                MOVEFILE_WRITE_THROUGH,
            )
        }
    };
    result.map_err(io::Error::from)
}

#[cfg(not(windows))]
fn replace_file(temporary: &Path, destination: &Path, _: bool) -> io::Result<()> {
    fs::rename(temporary, destination)
}

#[cfg(windows)]
fn dpapi(input: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::*,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: input
            .len()
            .try_into()
            .map_err(|_| "Credencial demasiado larga")?,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let result = unsafe {
        if protect {
            CryptProtectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    result
        .map_err(|_| "Windows no pudo proteger o recuperar la credencial con DPAPI".to_owned())?;
    let bytes =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
    }
    Ok(bytes)
}

#[cfg(not(windows))]
fn dpapi(_: &[u8], _: bool) -> Result<Vec<u8>, String> {
    Err(
        "La protección de credenciales requiere Windows DPAPI; no se guardará en texto plano"
            .into(),
    )
}

fn protect_url(url: &str) -> Result<String, String> {
    let protected = dpapi(url.as_bytes(), true)?;
    let encoded = protected
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(format!("{PROTECTED}{encoded}"))
}

fn unprotect_url(url: &str) -> Result<String, String> {
    let encoded = url
        .strip_prefix(PROTECTED)
        .ok_or("Formato de credencial inválido")?;
    if encoded.len() % 2 != 0 {
        return Err("Credencial protegida inválida".into());
    }
    let bytes = encoded
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or("Credencial protegida inválida")
        })
        .collect::<Result<Vec<_>, _>>()?;
    String::from_utf8(dpapi(&bytes, false)?).map_err(|_| "Credencial protegida inválida".into())
}

/// Redact full URLs, isolated keys, credentials and percent-decoded variants.
pub fn redact(text: &str, stream_url: &str) -> String {
    let mut secrets = vec![stream_url.to_owned()];
    if let Some((_, rest)) = stream_url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or(rest);
        if let Some((credentials, _)) = authority.rsplit_once('@') {
            secrets.extend(credentials.split(':').map(str::to_owned));
        }
        if let Some((_, path)) = rest.split_once('/') {
            secrets.extend(
                path.split(['?', '#'])
                    .next()
                    .unwrap_or("")
                    .split('/')
                    .map(str::to_owned),
            );
        }
        if let Some((_, query)) = rest.split_once('?') {
            for pair in query.split('#').next().unwrap_or("").split('&') {
                if let Some((_, value)) = pair.split_once('=') {
                    secrets.push(value.to_owned());
                }
            }
        }
        if let Some((_, fragment)) = rest.split_once('#') {
            secrets.push(fragment.to_owned());
        }
    }
    let decoded: Vec<_> = secrets
        .iter()
        .flat_map(|secret| {
            [
                percent_decode(secret),
                percent_decode(&secret.replace('+', " ")),
            ]
        })
        .collect();
    secrets.extend(decoded);
    let escaped: Vec<_> = secrets
        .iter()
        .map(|secret| {
            let debug = format!("{secret:?}");
            debug[1..debug.len() - 1].to_owned()
        })
        .collect();
    secrets.extend(escaped);
    secrets.retain(|secret| !secret.is_empty());
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.dedup();
    let mut redacted = text.to_owned();
    for secret in secrets {
        redacted = redacted.replace(&secret, "[oculto]");
    }
    // Hide any RTMP URL even when the diagnostic doesn't repeat the configured URL exactly.
    for scheme in ["rtmps://", "rtmp://"] {
        while let Some(start) = redacted.to_ascii_lowercase().find(scheme) {
            let end = redacted[start..]
                .find(|ch: char| ch.is_whitespace() || matches!(ch, '\'' | '"' | '<' | '>'))
                .map_or(redacted.len(), |length| start + length);
            redacted.replace_range(start..end, "[servidor]");
        }
    }
    redacted
}

fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut remaining = text.as_bytes();
    while let Some((&first, rest)) = remaining.split_first() {
        if first == b'%' && rest.len() >= 2 {
            if let Ok(pair) = std::str::from_utf8(&rest[..2]) {
                if let Ok(byte) = u8::from_str_radix(pair, 16) {
                    bytes.push(byte);
                    remaining = &rest[2..];
                    continue;
                }
            }
        }
        bytes.push(first);
        remaining = rest;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

pub fn status_message(message: Option<&str>, status: &str, stream_url: &str) -> String {
    let text = match message {
        Some(message) => format!("{message} · {status}"),
        None => status.to_owned(),
    };
    redact(&text, stream_url)
}

#[cfg(all(test, windows))]
#[path = "config_tests.rs"]
mod tests;
