use crate::{
    config::{self, OutputMode, Settings},
    preview::{PREVIEW_FPS, PREVIEW_HEIGHT, PREVIEW_WIDTH},
    scenes::{CaptureTarget, Overlay},
};
use ffmpeg_sidecar::{download, paths};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
pub(crate) fn resolve_or_download_ffmpeg() -> Result<PathBuf, String> {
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
pub(crate) fn build_ffmpeg_args(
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
        args.extend([
            "-progress".into(),
            "pipe:2".into(),
            "-stats_period".into(),
            "0.5".into(),
        ]);
        let format = settings.recording_format.to_ascii_lowercase();
        if !matches!(format.as_str(), "mkv" | "mp4" | "mov") {
            return Err("recording_format debe ser mkv, mp4 o mov".into());
        }
    }
    let scene = settings
        .scenes
        .get(settings.active_scene)
        .unwrap_or(&settings.scenes[0]);
    if !scene.primary_present || !scene.primary_visible {
        args.extend([
            "-re".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("color=c=black:s=1280x720:r={}", settings.fps),
        ]);
    } else {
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
    }
    let mut next_input = 1usize;
    let mut audio_indices = Vec::new();
    if let Some(url) = pc_audio_url {
        // The WAV header already describes the live audio stream. Avoid the
        // default multi-second probe while the desktop input is accumulating frames.
        args.extend(
            [
                "-rw_timeout",
                "3000000",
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
                "-rtbufsize".into(),
                "1048576".into(),
                "-f".into(),
                "dshow".into(),
                "-audio_buffer_size".into(),
                "100".into(),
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
    for source in scene.overlays.iter().filter(|source| source.visible) {
        match &source.kind {
            Overlay::Image { path, x, y } => {
                args.extend([
                    "-loop".into(),
                    "1".into(),
                    "-i".into(),
                    path.to_string_lossy().to_string(),
                ]);
                let input_label = if let Some(size) = &source.dimensions {
                    crate::scenes::validate_geometry(*x, *y, size.width, size.height)?;
                    let scaled = format!("image{}", filters.len());
                    filters.push(format!(
                        "[{next_input}:v]scale={}:{}[{scaled}]",
                        size.width, size.height
                    ));
                    scaled
                } else {
                    format!("{next_input}:v")
                };
                let label = format!("v{}", filters.len());
                filters.push(format!(
                    "[{current}][{input_label}]overlay={x}:{y}[{label}]"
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
                crate::scenes::validate_geometry(*x, *y, *width, *height)?;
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
                crate::scenes::validate_text(text, *size)?;
                let safe_text = escape_filter_text(text);
                let label = format!("v{}", filters.len());
                filters.push(format!("[{current}]drawtext=text={safe_text}:expansion=none:x={x}:y={y}:fontsize={size}:fontcolor=white:borderw=2[{label}]"));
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
        // Each stream has its own normalization/resampling/observation chain.
        // Metadata and silence detection happen BEFORE the existing master controls.
        for index in &audio_indices {
            filters.push(format!("[{index}:a:0]asetpts=PTS-STARTPTS,aresample=48000:async=1000:first_pts=0,ashowinfo@audio_{index},silencedetect@audio_{index}=n=-60dB:d=1[audio_{index}]"));
        }
        let mixed = if audio_indices.len() == 1 {
            format!("audio_{}", audio_indices[0])
        } else {
            let inputs = audio_indices
                .iter()
                .map(|index| format!("[audio_{index}]"))
                .collect::<String>();
            let weights =
                vec![format!("{:.9}", 1.0 / audio_indices.len() as f64); audio_indices.len()]
                    .join(" ");
            // Fixed headroom: EOF of another input must not automatically boost a remaining track.
            filters.push(format!("{inputs}amix=inputs={}:duration=longest:dropout_transition=0:weights='{weights}':normalize=0[amix_out]",audio_indices.len()));
            "amix_out".into()
        };
        if audio_filters.is_empty() {
            audio_map = Some(format!("[{mixed}]"));
        } else {
            filters.push(format!("[{mixed}]{}[audio_out]", audio_filters.join(",")));
            audio_map = Some("[audio_out]".into());
        }
    }

    args.extend(["-filter_complex".into(), filters.join(";").into()]);

    if !preview_only {
        args.extend(["-map".into(), record_video_map.unwrap()]);
        if let Some(audio_map) = audio_map {
            args.extend(["-map".into(), audio_map]);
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
                args.extend(["-rw_timeout".into(), "5000000".into()]);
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

    Ok(args)
}

pub(crate) fn escape_filter_text(input: &str) -> String {
    // First protect drawtext option delimiters; then protect filtergraph delimiters.
    // There is no shell quoting here: the whole graph is a single process argument.
    let option = input
        .chars()
        .flat_map(|ch| {
            if matches!(ch, '\\' | '\'' | ':') || ch.is_whitespace() {
                vec!['\\', ch]
            } else {
                vec![ch]
            }
        })
        .collect::<String>();
    option
        .chars()
        .flat_map(|ch| {
            if matches!(ch, '\\' | '\'' | '[' | ']' | ',' | ';') {
                vec!['\\', ch]
            } else {
                vec![ch]
            }
        })
        .collect()
}

pub(crate) fn redact_ffmpeg_log(text: &str, secret: &str) -> String {
    config::redact(text, secret)
}
pub(crate) fn log_ffmpeg_command(ffmpeg: &Path, args: &[String], secret: &str) {
    // Debug quoting preserves argument boundaries, including device names with spaces.
    let command = format!("{:?} {:?}", ffmpeg, args);
    eprintln!("[FFmpeg] {}", redact_ffmpeg_log(&command, secret));
}

pub(crate) fn read_ffmpeg_log(
    stderr: std::process::ChildStderr,
    diagnostics: Arc<Mutex<Vec<u8>>>,
    source: &str,
    secret: &str,
) {
    read_ffmpeg_log_monitored(stderr, diagnostics, source, secret, None);
}
pub(crate) fn read_ffmpeg_log_monitored(
    stderr: std::process::ChildStderr,
    diagnostics: Arc<Mutex<Vec<u8>>>,
    source: &str,
    secret: &str,
    monitor: Option<crate::audio_monitor::SharedMonitor>,
) {
    read_ffmpeg_log_observed(stderr, diagnostics, source, secret, monitor, None);
}
pub(crate) fn read_ffmpeg_log_observed(
    stderr: std::process::ChildStderr,
    diagnostics: Arc<Mutex<Vec<u8>>>,
    source: &str,
    secret: &str,
    monitor: Option<crate::audio_monitor::SharedMonitor>,
    evidence: Option<crate::output_state::SharedEvidence>,
) {
    for line in BufReader::new(stderr).split(b'\n') {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                eprintln!("[FFmpeg/{source}] Error leyendo el registro: {error}");
                if let Some(evidence) = &evidence {
                    evidence.lock().unwrap_or_else(|e| e.into_inner()).error =
                        Some(redact_ffmpeg_log(
                            &format!("No se pudo leer el registro de FFmpeg: {error}"),
                            secret,
                        ));
                }
                break;
            }
        };
        let raw = String::from_utf8_lossy(&line);
        if evidence.as_ref().is_some_and(|evidence| {
            evidence
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .observe(&raw, std::time::Instant::now())
        }) {
            continue;
        }
        if monitor.as_ref().is_some_and(|monitor| {
            monitor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .observe(&raw, std::time::Instant::now())
        }) {
            continue;
        }
        let line = redact_ffmpeg_log(&raw, secret);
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
