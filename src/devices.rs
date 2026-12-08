use crate::scenes::CaptureTarget;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CameraMode {
    pub(crate) size: String,
    pub(crate) fps: String,
    pub(crate) format: String,
    pub(crate) compressed: bool,
}

impl CameraMode {
    pub(crate) fn label(&self) -> String {
        format!("{} · {} fps · {}", self.size, self.fps, self.format)
    }
}

pub(crate) fn camera_modes(stderr: &[u8], device: &str) -> Result<Vec<CameraMode>, String> {
    let mut modes = Vec::new();
    for line in String::from_utf8_lossy(stderr).lines() {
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
#[derive(Default)]
pub(crate) struct DiscoveredDevices {
    pub(crate) cameras: Vec<String>,
    pub(crate) audio: Vec<String>,
}

#[cfg(windows)]
pub(crate) fn enumerate_directshow_devices() -> Result<DiscoveredDevices, String> {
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
pub(crate) fn enumerate_directshow_devices() -> Result<DiscoveredDevices, String> {
    Err("la enumeracion DirectShow solo esta disponible en Windows".into())
}

#[cfg(windows)]
pub(crate) fn desktop_screens() -> Vec<CaptureTarget> {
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
pub(crate) fn desktop_screens() -> Vec<CaptureTarget> {
    vec![]
}

pub(crate) fn preferred_index(names: &[String], preferred: Option<&str>) -> Option<usize> {
    match preferred {
        Some(name) => names.iter().position(|candidate| candidate == name),
        None => (!names.is_empty()).then_some(0),
    }
}
pub(crate) fn availability_warnings(
    settings: &crate::config::Settings,
    devices: &DiscoveredDevices,
    screens: &[CaptureTarget],
    missing_images: &std::collections::BTreeSet<std::path::PathBuf>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut camera = |device: &str| {
        if !devices.cameras.iter().any(|name| name == device) {
            warnings.push(format!("Cámara no disponible o desconectada: {device}"));
        }
    };
    if let Some(scene) = settings.scenes.get(settings.active_scene) {
        if scene.primary_present
            && let CaptureTarget::Camera { device } = settings.active_target()
        {
            camera(device);
        }
        for source in &scene.overlays {
            if let crate::scenes::Overlay::Camera { device, .. } = &source.kind {
                camera(device);
            }
        }
        for source in &scene.overlays {
            if let crate::scenes::Overlay::Image { path, .. } = &source.kind
                && missing_images.contains(path)
            {
                warnings.push(format!("Imagen no disponible: {}", path.display()));
            }
        }
        if scene.primary_present {
            match settings.active_target() {
                CaptureTarget::Desktop if screens.is_empty() => {
                    warnings.push("No hay una pantalla disponible".into())
                }
                CaptureTarget::Region {
                    x,
                    y,
                    width,
                    height,
                } => {
                    let contained=screens.iter().any(|screen|matches!(screen,CaptureTarget::Region{x:sx,y:sy,width:sw,height:sh} if i64::from(*x)>=i64::from(*sx) && i64::from(*y)>=i64::from(*sy) && i64::from(*x)+i64::from(*width)<=i64::from(*sx)+i64::from(*sw) && i64::from(*y)+i64::from(*height)<=i64::from(*sy)+i64::from(*sh)));
                    if !contained {
                        warnings.push("Pantalla seleccionada desconectada o con disposición/resolución distinta; vuelve a elegirla".into());
                    }
                }
                _ => {}
            }
        }
    }
    for device in &settings.audio_devices {
        if !devices.audio.contains(device) {
            warnings.push(format!(
                "Entrada de audio no disponible o desconectada: {device}"
            ));
        }
    }
    warnings.sort();
    warnings.dedup();
    warnings
}
