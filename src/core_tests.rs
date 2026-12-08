//! Characterization tests: these lock down current behavior before extraction.
use crate::ffmpeg::{escape_filter_text, redact_ffmpeg_log};
use crate::{
    config::{OutputMode, Settings},
    devices::{CameraMode, camera_modes},
    ffmpeg::build_ffmpeg_args,
    scenes::{CaptureTarget, Overlay, Scene},
};
use std::path::{Path, PathBuf};

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn filter(args: &[String]) -> &str {
    let index = args
        .iter()
        .position(|arg| arg == "-filter_complex")
        .unwrap();
    &args[index + 1]
}

fn mapped_streams(args: &[String]) -> Vec<&str> {
    args.windows(2)
        .filter(|pair| pair[0] == "-map")
        .map(|pair| pair[1].as_str())
        .collect()
}

#[test]
fn desktop_preview_arguments_match_the_current_complete_command() {
    let args = build_ffmpeg_args(&Settings::default(), None, true, None).unwrap();
    assert_eq!(
        args,
        strings(&[
            "-hide_banner",
            "-loglevel",
            "info",
            "-nostats",
            "-y",
            "-f",
            "gdigrab",
            "-framerate",
            "30",
            "-i",
            "desktop",
            "-filter_complex",
            "[0:v]fps=30,scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2,format=bgra[preview_v]",
            "-map",
            "[preview_v]",
            "-an",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "bgra",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
    );
}

#[test]
fn recording_arguments_match_the_current_complete_command() {
    let args = build_ffmpeg_args(
        &Settings::default(),
        Some(Path::new("capture.mkv")),
        false,
        None,
    )
    .unwrap();
    assert_eq!(
        args,
        strings(&[
            "-hide_banner",
            "-loglevel",
            "info",
            "-nostats",
            "-y",
            "-progress",
            "pipe:2",
            "-stats_period",
            "0.5",
            "-f",
            "gdigrab",
            "-framerate",
            "30",
            "-i",
            "desktop",
            "-filter_complex",
            "[0:v]split=2[record_v][preview_source];[preview_source]fps=30,scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2,format=bgra[preview_v]",
            "-map",
            "[record_v]",
            "-an",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "veryfast",
            "-tune",
            "zerolatency",
            "-b:v",
            "4500k",
            "capture.mkv",
            "-map",
            "[preview_v]",
            "-an",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "bgra",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
    );
}

#[test]
fn regions_keep_negative_monitor_coordinates_and_window_titles_are_single_arguments() {
    let mut settings = Settings::default();
    settings.target = CaptureTarget::Region {
        x: -1920,
        y: -1080,
        width: 1920,
        height: 1080,
    };
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert_eq!(
        &args[5..17],
        &strings(&[
            "-f",
            "gdigrab",
            "-framerate",
            "30",
            "-offset_x",
            "-1920",
            "-offset_y",
            "-1080",
            "-video_size",
            "1920x1080",
            "-i",
            "desktop"
        ])
    );
    settings.target = CaptureTarget::Window {
        title: "Mi ventana: edición".into(),
    };
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert!(args.contains(&"title=Mi ventana: edición".into()));
}

#[test]
fn camera_modes_are_applied_before_opening_the_input() {
    let mut settings = Settings::default();
    settings.target = CaptureTarget::Camera {
        device: "HD Webcam".into(),
    };
    for (compressed, option, format) in [
        (true, "-vcodec", "mjpeg"),
        (false, "-pixel_format", "yuyv422"),
    ] {
        settings.camera_modes.insert(
            "HD Webcam".into(),
            CameraMode {
                size: "1920x1080".into(),
                fps: "29.97".into(),
                format: format.into(),
                compressed,
            },
        );
        let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
        assert_eq!(
            &args[5..15],
            &strings(&[
                "-f",
                "dshow",
                option,
                format,
                "-video_size",
                "1920x1080",
                "-framerate",
                "29.97",
                "-i",
                "video=HD Webcam"
            ])
        );
    }
}

#[test]
fn camera_without_explicit_mode_does_not_invent_capture_options() {
    let mut settings = Settings::default();
    settings.target = CaptureTarget::Camera {
        device: "HD Webcam".into(),
    };
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert_eq!(
        &args[5..9],
        &strings(&["-f", "dshow", "-i", "video=HD Webcam"])
    );
}

#[test]
fn preview_does_not_open_microphones() {
    let mut settings = Settings::default();
    settings.audio_enabled = true;
    settings.audio_devices = vec!["Mic A".into(), "Mic B".into()];
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert!(!args.iter().any(|arg| arg.starts_with("audio=")));
    assert!(!filter(&args).contains("amix"));
}

#[test]
fn one_microphone_uses_a_direct_map_and_applies_gain_and_filter() {
    let mut settings = Settings::default();
    settings.audio_enabled = true;
    settings.audio_devices = vec!["Mic A".into()];
    settings.audio_gain = 1.5;
    settings.audio_filter = Some("highpass=f=80".into());
    let args = build_ffmpeg_args(&settings, Some(Path::new("capture.mkv")), false, None).unwrap();
    assert_eq!(
        mapped_streams(&args),
        ["[record_v]", "[audio_out]", "[preview_v]"]
    );
    assert!(!filter(&args).contains("amix"));
    assert!(filter(&args).contains("[audio_1]volume=1.5,highpass=f=80[audio_out]"));
    assert!(
        filter(&args)
            .contains("[1:a:0]asetpts=PTS-STARTPTS,aresample=48000:async=1000:first_pts=0")
    );
}

#[test]
fn loopback_and_two_microphones_keep_correct_indices_with_visual_overlays() {
    let mut settings = Settings::default();
    settings.audio_enabled = true;
    settings.audio_devices = vec!["Mic A".into(), "Mic B".into()];
    settings.audio_muted = true;
    settings.audio_gain = 1.8;
    settings.audio_filter = Some("highpass=f=80".into());
    settings.scenes[0].overlays = vec![
        Overlay::Image {
            path: PathBuf::from("logo.png"),
            x: 10,
            y: 20,
        }
        .into(),
        Overlay::Camera {
            device: "HD Webcam".into(),
            x: 30,
            y: 40,
            width: 480,
            height: 270,
        }
        .into(),
    ];
    let args = build_ffmpeg_args(
        &settings,
        Some(Path::new("capture.mkv")),
        false,
        Some("tcp://127.0.0.1:12345"),
    )
    .unwrap();
    let inputs: Vec<_> = args
        .windows(2)
        .filter(|pair| pair[0] == "-i")
        .map(|pair| pair[1].as_str())
        .collect();
    assert_eq!(
        inputs,
        [
            "desktop",
            "tcp://127.0.0.1:12345",
            "audio=Mic A",
            "audio=Mic B",
            "logo.png",
            "video=HD Webcam"
        ]
    );
    let graph = filter(&args);
    assert!(graph.starts_with(
        "[0:v][4:v]overlay=10:20[v0];[5:v]scale=480:270[camera1];[v0][camera1]overlay=30:40[v2]"
    ));
    assert!(graph.contains("[audio_1][audio_2][audio_3]amix=inputs=3:duration=longest:dropout_transition=0:weights='0.333333333 0.333333333 0.333333333':normalize=0[amix_out]"));
    assert!(graph.ends_with("[amix_out]volume=0,highpass=f=80[audio_out]"));
    assert!(!graph.contains("volume=1.8"));
    assert_eq!(
        mapped_streams(&args),
        ["[record_v]", "[audio_out]", "[preview_v]"]
    );
}

#[test]
fn loopback_is_independent_of_microphone_enable_flag() {
    let args = build_ffmpeg_args(
        &Settings::default(),
        Some(Path::new("capture.mkv")),
        false,
        Some("tcp://127.0.0.1:12345"),
    )
    .unwrap();
    assert_eq!(
        mapped_streams(&args),
        ["[record_v]", "[audio_1]", "[preview_v]"]
    );
    assert!(
        args.windows(4)
            .any(|part| part == ["-f", "wav", "-i", "tcp://127.0.0.1:12345"])
    );
}

#[test]
fn text_and_video_filter_keep_order_and_current_escaping() {
    let mut settings = Settings::default();
    settings.scenes[0].overlays = vec![
        Overlay::Text {
            text: "Hora: 50%'\\".into(),
            x: 12,
            y: 24,
            size: 32,
        }
        .into(),
    ];
    settings.video_filter = Some("hflip".into());
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert_eq!(escape_filter_text("Hora: 50%'\\"), r"Hora\\:\\ 50%\\\'\\\\");
    assert!(filter(&args).starts_with(r"[0:v]drawtext=text=Hora\\:\\ 50%\\\'\\\\:expansion=none:x=12:y=24:fontsize=32:fontcolor=white:borderw=2[v0];[v0]hflip[v1];[v1]fps=30,"));
}

#[test]
fn streaming_destination_is_not_used_for_local_recording() {
    let mut settings = Settings::default();
    settings.output_mode = OutputMode::Streaming;
    assert!(
        build_ffmpeg_args(&settings, None, false, None)
            .unwrap_err()
            .contains("Guarda el servidor")
    );
    settings.stream_url = "rtmps://server/live/TEST-SECRET".into();
    let args = build_ffmpeg_args(&settings, None, false, None).unwrap();
    let destination = args
        .iter()
        .position(|arg| arg == "rtmps://server/live/TEST-SECRET")
        .unwrap();
    assert_eq!(
        &args[destination - 2..=destination],
        &strings(&["-f", "flv", "rtmps://server/live/TEST-SECRET"])
    );
    assert!(destination < args.iter().position(|arg| arg == "pipe:1").unwrap());
    settings.output_mode = OutputMode::Recording;
    let local = build_ffmpeg_args(&settings, Some(Path::new("capture.mkv")), false, None).unwrap();
    assert!(!local.contains(&settings.stream_url));
    assert!(local.iter().any(|arg| arg == "capture.mkv"));
}

#[test]
fn unsupported_formats_missing_scenes_and_missing_output_keep_their_errors() {
    let mut settings = Settings::default();
    settings.recording_format = "avi".into();
    assert_eq!(
        build_ffmpeg_args(&settings, Some(Path::new("capture.avi")), false, None).unwrap_err(),
        "recording_format debe ser mkv, mp4 o mov"
    );
    assert!(build_ffmpeg_args(&settings, None, true, None).is_ok());
    settings.recording_format = "mkv".into();
    assert_eq!(
        build_ffmpeg_args(&settings, None, false, None).unwrap_err(),
        "Falta la ruta del archivo de grabacion"
    );
    settings.scenes.clear();
    assert_eq!(
        build_ffmpeg_args(&settings, None, true, None).unwrap_err(),
        "Crea al menos una escena en capture-config.json"
    );
}

#[test]
fn active_scene_target_overrides_global_and_legacy_scene_uses_global() {
    let mut settings = Settings::default();
    settings.target = CaptureTarget::Window {
        title: "Global".into(),
    };
    assert!(matches!(
        settings.active_target(),
        CaptureTarget::Window { .. }
    ));
    settings.scenes.push(Scene {
        name: "Cámara".into(),
        target: Some(CaptureTarget::Camera {
            device: "HD Webcam".into(),
        }),
        overlays: vec![],
        ..Scene::default()
    });
    settings.active_scene = 1;
    assert!(
        matches!(settings.active_target(), CaptureTarget::Camera { device } if device == "HD Webcam")
    );
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert!(args.contains(&"video=HD Webcam".into()));
    settings.active_scene = 50;
    assert!(matches!(
        settings.active_target(),
        CaptureTarget::Window { .. }
    ));
}

#[test]
fn invalid_scene_index_retains_existing_first_scene_overlay_fallback() {
    let mut settings = Settings::default();
    settings.active_scene = 99;
    settings.scenes[0].overlays = vec![
        Overlay::Text {
            text: "Fallback".into(),
            x: 0,
            y: 0,
            size: 12,
        }
        .into(),
    ];
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert!(filter(&args).starts_with("[0:v]drawtext=text=Fallback:expansion=none"));
}

#[test]
fn old_config_keeps_new_optional_defaults_and_serialization_tags() {
    let settings: Settings =
        serde_json::from_str(include_str!("../capture-config.example.json")).unwrap();
    assert!(!settings.pc_audio_enabled);
    assert!(settings.camera_modes.is_empty());
    assert!(settings.scenes[0].target.is_none());
    let serialized = serde_json::to_value(&settings).unwrap();
    assert_eq!(serialized["target"]["type"], "desktop");
    assert_eq!(serialized["output_mode"], "recording");
    assert_eq!(serialized["scenes"][0]["overlays"][2]["type"], "camera");
    assert_eq!(settings.layout.sidebar_width, 360.);
    assert_eq!(
        settings.layout.panel_heights,
        [165., 330., 280., 250., 290.]
    );
    let mut invalid = serialized;
    invalid["fps"] = serde_json::json!("not a number");
    assert!(serde_json::from_value::<Settings>(invalid).is_err());
}

#[test]
fn camera_mode_parser_keeps_reported_endpoints_and_removes_duplicates() {
    let log = b"[dshow] pixel_format=yuyv422 min s=640x480 fps=15 max s=1920x1080 fps=30\n[dshow] pixel_format=yuyv422 min s=640x480 fps=15 max s=1920x1080 fps=30\n[dshow] vcodec=mjpeg min s=1280x720 fps=29.97 max s=1280x720 fps=29.97\n[error] unrelated diagnostic";
    let modes = camera_modes(log, "Camera").unwrap();
    assert_eq!(modes.len(), 3);
    assert_eq!(modes[0].label(), "640x480 · 15 fps · yuyv422");
    assert_eq!(modes[1].fps, "30");
    assert!(modes[2].compressed);
    assert_eq!(modes[2].format, "mjpeg");
    assert!(camera_modes(b"malformed output", "Camera").is_err());
}

#[test]
fn log_redaction_does_not_change_arguments_given_to_ffmpeg() {
    let mut settings = Settings::default();
    settings.output_mode = OutputMode::Streaming;
    settings.stream_url = "rtmps://host/live/SECRET%2FKEY?token=TOKEN".into();
    let args = build_ffmpeg_args(&settings, None, false, None).unwrap();
    let log = redact_ffmpeg_log(&format!("{args:?} SECRET/KEY TOKEN"), &settings.stream_url);
    assert!(!log.contains("SECRET"));
    assert!(!log.contains("TOKEN"));
    assert!(args.contains(&settings.stream_url));
}
