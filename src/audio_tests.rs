//! Controlled audio regressions; the optional FFmpeg test opens no physical devices.
use crate::{
    audio_monitor::AudioMonitor,
    config::Settings,
    ffmpeg::{build_ffmpeg_args, read_ffmpeg_log_monitored},
    ffmpeg_process::{ProcessManager, ProcessOptions},
};
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
#[test]
fn each_audio_input_is_observed_before_global_gain_and_has_bounded_capture_options() {
    let mut settings = Settings::default();
    settings.audio_enabled = true;
    settings.audio_devices = vec!["A".into(), "B".into()];
    settings.audio_gain = 0.5;
    let args = build_ffmpeg_args(
        &settings,
        Some(Path::new("capture.mkv")),
        false,
        Some("tcp://127.0.0.1:12345"),
    )
    .unwrap();
    let graph = &args[args.iter().position(|v| v == "-filter_complex").unwrap() + 1];
    for index in 1..=3 {
        assert!(graph.contains(&format!("[{index}:a:0]asetpts=PTS-STARTPTS,aresample=48000:async=1000:first_pts=0,ashowinfo@audio_{index},silencedetect@audio_{index}=n=-60dB:d=1[audio_{index}]")));
    }
    assert!(graph.contains("[audio_1][audio_2][audio_3]amix=inputs=3:duration=longest:dropout_transition=0:weights='0.333333333 0.333333333 0.333333333':normalize=0[amix_out]"));
    assert!(graph.ends_with("[amix_out]volume=0.5[audio_out]"));
    assert!(args.windows(2).any(|p| p == ["-rw_timeout", "3000000"]));
    assert_eq!(args.iter().filter(|v| v.as_str() == "1048576").count(), 2);
    assert!(!args.iter().any(|a| a == "-thread_queue_size"));
}
#[test]
fn empty_audio_does_not_create_filters_or_telemetry() {
    let settings = Settings::default();
    let monitor = AudioMonitor::new(&settings);
    assert!(monitor.lock().unwrap().tracks.is_empty());
    let args = build_ffmpeg_args(&settings, Some(Path::new("capture.mkv")), false, None).unwrap();
    assert!(
        !args
            .iter()
            .any(|a| a.contains("ashowinfo") || a.contains("aresample"))
    );
}
#[test]
fn overload_and_unknown_tracks_cannot_be_displayed_as_healthy_signal() {
    let mut settings = Settings::default();
    settings.audio_enabled = true;
    settings.audio_devices = vec!["A".into()];
    let monitor = AudioMonitor::new(&settings);
    let mut monitor = monitor.lock().unwrap();
    let now = Instant::now();
    assert!(!monitor.observe("[ashowinfo@audio_99 @ x] nb_samples:480", now));
    assert!(monitor.tracks[0].last_frame.is_none());
    assert!(monitor.observe("[dshow @ x] real-time buffer too full! frame dropped!", now));
    assert!(monitor.stalled(now).unwrap().contains("saturación"));
}
#[test]
fn supervisor_stops_a_stalled_audio_track_without_waiting_for_a_device() {
    let mut settings = Settings::default();
    settings.audio_enabled = true;
    settings.audio_devices = vec!["Test mic".into()];
    let monitor = AudioMonitor::new(&settings);
    monitor.lock().unwrap().tracks[0].last_frame = Some(Instant::now() - Duration::from_secs(4));
    let manager = ProcessManager::default();
    let mut options = ProcessOptions::new(true, None);
    options.audio_monitor = Some(monitor);
    let process = manager
        .spawn(
            options,
            || {
                let mut command = Command::new(std::env::current_exe()?);
                command
                    .args([
                        "--exact",
                        "ffmpeg_process::tests::child_fixture",
                        "--nocapture",
                    ])
                    .env("CAPTURE_LIFECYCLE_CHILD", "graceful")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                Ok((command, None))
            },
            |mut stdout| {
                let mut data = Vec::new();
                stdout.read_to_end(&mut data).unwrap();
            },
            |mut stderr| {
                let mut data = Vec::new();
                stderr.read_to_end(&mut data).unwrap();
            },
        )
        .unwrap();
    let outcome = process.result.recv_blocking().unwrap();
    manager.shutdown();
    assert!(!outcome.forced);
    assert!(outcome.error.unwrap().contains("Test mic"));
}
#[test]
#[ignore = "Requiere RUST_CAPTURE_TEST_FFMPEG; audio sintético, sin hardware"]
fn real_ffmpeg_audio_mix_mute_and_per_track_silence_are_measured() {
    let exe = std::env::var_os("RUST_CAPTURE_TEST_FFMPEG")
        .expect("Indica FFmpeg local; no se descarga ninguno");
    for (muted, early_eof) in [(false, false), (true, false), (false, true)] {
        let mut settings = Settings::default();
        settings.audio_enabled = true;
        settings.audio_devices = vec!["Constant".into(), "Silent".into()];
        settings.audio_gain = 0.5;
        settings.audio_muted = muted;
        let args =
            build_ffmpeg_args(&settings, Some(Path::new("unused.mkv")), false, None).unwrap();
        let full = &args[args.iter().position(|v| v == "-filter_complex").unwrap() + 1];
        let start = full.find("[1:a:0]").unwrap();
        let graph = full[start..].to_owned();
        let monitor = AudioMonitor::new(&settings);
        let observed = monitor.clone();
        let samples = Arc::new(Mutex::new(Vec::new()));
        let sink = samples.clone();
        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let log = diagnostics.clone();
        let executable = exe.clone();
        let manager = ProcessManager::default();
        let mut options = ProcessOptions::new(false, None);
        options.runtime_limit = Some(Duration::from_secs(10));
        let process = manager
            .spawn(
                options,
                move || {
                    let mut command = Command::new(executable);
                    command
                        .args([
                            "-hide_banner",
                            "-loglevel",
                            "info",
                            "-f",
                            "lavfi",
                            "-i",
                            "color=s=16x16:r=1:d=1.1",
                            "-f",
                            "lavfi",
                            "-i",
                            "aevalsrc=0.5:s=48000:d=1.1",
                            "-f",
                            "lavfi",
                            "-i",
                            if early_eof {
                                "aevalsrc=0:s=48000:d=0.05"
                            } else {
                                "aevalsrc=0:s=48000:d=1.1"
                            },
                            "-filter_complex",
                            &graph,
                            "-map",
                            "[audio_out]",
                            "-t",
                            "1.1",
                            "-f",
                            "f32le",
                            "pipe:1",
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    Ok((command, None))
                },
                move |mut stdout| {
                    stdout.read_to_end(&mut sink.lock().unwrap()).unwrap();
                },
                move |stderr| {
                    read_ffmpeg_log_monitored(stderr, log, "prueba audio", "", Some(observed))
                },
            )
            .unwrap();
        let outcome = process.result.recv_blocking().unwrap();
        manager.shutdown();
        assert!(
            outcome.error.is_none() && outcome.status.is_some_and(|s| s.success()),
            "{}",
            String::from_utf8_lossy(&diagnostics.lock().unwrap())
        );
        let bytes = samples.lock().unwrap();
        assert!(bytes.len() >= 48000 * 4);
        let values = bytes
            .chunks_exact(4)
            .map(|p| f32::from_le_bytes(p.try_into().unwrap()))
            .collect::<Vec<_>>();
        let mean = values.iter().map(|v| v.abs()).sum::<f32>() / values.len() as f32;
        if muted {
            assert!(mean < 0.00001);
        } else {
            assert!((mean - 0.125).abs() < 0.005, "ganancia real: {mean}");
        }
        let monitor = monitor.lock().unwrap();
        assert!(
            monitor
                .tracks
                .iter()
                .all(|track| track.last_frame.is_some())
        );
        assert_eq!(monitor.tracks[0].silent, None);
        if !early_eof {
            assert_eq!(monitor.tracks[1].silent, Some(true));
        } else {
            let tail = &values[values.len() - 4800..];
            let mean = tail.iter().map(|value| value.abs()).sum::<f32>() / tail.len() as f32;
            assert!(
                (mean - 0.125).abs() < 0.005,
                "EOF de otra pista no debe subir la restante: {mean}"
            );
        }
    }
}
