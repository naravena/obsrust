//! Opt-in tests against an existing FFmpeg, with synthetic video only.
use crate::{
    config::{OutputMode, Settings},
    ffmpeg,
    ffmpeg_process::{ProcessManager, ProcessOptions},
    output_state::{Evidence, Kind},
    preview,
};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[test]
#[ignore = "Requiere RUST_CAPTURE_TEST_FFMPEG; servidor RTMP local sintético"]
fn local_rtmp_activity_then_server_disconnection_is_not_success() {
    let exe = std::env::var_os("RUST_CAPTURE_TEST_FFMPEG").expect("Indica un FFmpeg local");
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "rtmp://127.0.0.1:{}/live/phase7",
        socket.local_addr().unwrap().port()
    );
    drop(socket);
    let manager = ProcessManager::default();
    let executable = exe.clone();
    let address = url.clone();
    let mut options = ProcessOptions::new(false, None);
    options.runtime_limit = Some(Duration::from_secs(20));
    let server = manager
        .spawn(
            options,
            move || {
                let mut command = Command::new(executable);
                command
                    .args([
                        "-hide_banner",
                        "-loglevel",
                        "error",
                        "-listen",
                        "1",
                        "-timeout",
                        "10",
                        "-i",
                        &address,
                        "-c",
                        "copy",
                        "-f",
                        "null",
                        "-",
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                Ok((command, None))
            },
            |mut stdout| {
                let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            },
            |mut stderr| {
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            },
        )
        .unwrap();
    // Do not probe with TCP: that would consume the one-client RTMP listener.
    std::thread::sleep(Duration::from_millis(500));
    let mut settings = Settings::default();
    settings.scenes[0].primary_present = false;
    settings.audio_enabled = false;
    settings.output_mode = OutputMode::Streaming;
    settings.stream_url = url;
    let args = ffmpeg::build_ffmpeg_args(&settings, None, false, None).unwrap();
    let evidence = Evidence::new(Kind::Streaming);
    let observed = evidence.clone();
    let diagnostics = Arc::new(Mutex::new(Vec::new()));
    let log = diagnostics.clone();
    let (producer, consumer) = preview::channel();
    drop(consumer);
    let mut options = ProcessOptions::new(true, None);
    options.output_evidence = Some(evidence.clone());
    options.runtime_limit = Some(Duration::from_secs(12));
    let client = manager
        .spawn(
            options,
            move || {
                let mut command = Command::new(exe);
                command
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                Ok((command, None))
            },
            move |stdout| preview::read_preview_frames(stdout, producer),
            move |stderr| {
                ffmpeg::read_ffmpeg_log_observed(
                    stderr,
                    log,
                    "RTMP local",
                    "",
                    None,
                    Some(observed),
                );
            },
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    while !evidence.lock().unwrap().active && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        evidence.lock().unwrap().active,
        "{}",
        String::from_utf8_lossy(&diagnostics.lock().unwrap())
    );
    server.stop();
    let _ = server.result.recv_blocking().unwrap();
    let outcome = client.result.recv_blocking().unwrap();
    manager.shutdown();
    assert!(!outcome.cancelled);
    assert!(outcome.error.is_some() || !outcome.status.unwrap().success());
    let message = crate::output_state::failure(
        Kind::Streaming,
        &outcome,
        &String::from_utf8_lossy(&diagnostics.lock().unwrap()),
        &settings.stream_url,
    );
    assert!(message.contains("Código de salida"));
    assert!(!message.contains("/live/phase7"));
}

#[test]
#[ignore = "Requiere RUST_CAPTURE_TEST_FFMPEG; salidas sintéticas, sin hardware"]
fn real_output_evidence_closed_preview_and_output_failures() {
    let exe = std::env::var_os("RUST_CAPTURE_TEST_FFMPEG").expect("Indica un FFmpeg local");
    let file = std::env::temp_dir().join(format!("phase7-output-{}.mkv", std::process::id()));
    let mut settings = Settings::default();
    settings.scenes[0].primary_present = false;
    settings.audio_enabled = false;
    let run = |settings: &Settings,
               encoder_failure: bool,
               path: &std::path::Path,
               expect_active: bool| {
        let mut args = ffmpeg::build_ffmpeg_args(settings, Some(path), false, None).unwrap();
        if encoder_failure {
            let encoder = args.iter().position(|a| a == "libx264").unwrap();
            args[encoder] = "phase7_missing_encoder".into();
        }
        let kind = if matches!(settings.output_mode, OutputMode::Recording) {
            Kind::Recording
        } else {
            Kind::Streaming
        };
        let evidence = Evidence::new(kind);
        let log = Arc::new(Mutex::new(Vec::new()));
        let diagnostics = log.clone();
        let observed = evidence.clone();
        let (producer, consumer) = preview::channel();
        drop(consumer); // A hidden/closed preview must not block the encoded output.
        let manager = ProcessManager::default();
        let mut options = ProcessOptions::new(true, None);
        options.output_evidence = Some(evidence.clone());
        options.runtime_limit = Some(Duration::from_secs(8));
        let executable = exe.clone();
        let process = manager
            .spawn(
                options,
                move || {
                    let mut command = Command::new(executable);
                    command
                        .args(args)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    Ok((command, None))
                },
                move |stdout| preview::read_preview_frames(stdout, producer),
                move |stderr| {
                    ffmpeg::read_ffmpeg_log_observed(
                        stderr,
                        diagnostics,
                        "prueba",
                        "",
                        None,
                        Some(observed),
                    );
                },
            )
            .unwrap();
        if expect_active {
            let deadline = Instant::now() + Duration::from_secs(6);
            while !evidence.lock().unwrap().active && Instant::now() < deadline {
                assert!(
                    process.result.is_empty(),
                    "{}",
                    String::from_utf8_lossy(&log.lock().unwrap())
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(
                evidence.lock().unwrap().active,
                "No hubo paquetes de salida"
            );
            process.stop();
        }
        let outcome = process.result.recv_blocking().unwrap();
        manager.shutdown();
        let text = String::from_utf8_lossy(&log.lock().unwrap()).into_owned();
        if expect_active {
            assert!(
                !outcome.forced && outcome.cancelled && outcome.status.unwrap().success(),
                "{text} {outcome:?}"
            );
        } else {
            assert!(!evidence.lock().unwrap().active);
            assert!(!outcome.status.unwrap().success());
            let message = crate::output_state::failure(kind, &outcome, &text, "");
            assert!(message.contains("Código de salida"));
            assert!(message.contains("Fallo"), "{message}");
        }
    };
    run(&settings, false, &file, true);
    assert!(std::fs::metadata(&file).unwrap().len() > 0);
    // Decode the completed file using the same supervised ownership/timeout path.
    let manager = ProcessManager::default();
    let executable = exe.clone();
    let source = file.clone();
    let mut options = ProcessOptions::new(false, None);
    options.runtime_limit = Some(Duration::from_secs(8));
    let decode = manager
        .spawn(
            options,
            move || {
                let mut command = Command::new(executable);
                command
                    .args(["-v", "error", "-i"])
                    .arg(source)
                    .args(["-f", "null", "-"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                Ok((command, None))
            },
            |mut stdout| {
                std::io::copy(&mut stdout, &mut std::io::sink()).unwrap();
            },
            |mut stderr| {
                let mut bytes = Vec::new();
                stderr.read_to_end(&mut bytes).unwrap();
            },
        )
        .unwrap();
    assert!(
        decode
            .result
            .recv_blocking()
            .unwrap()
            .status
            .unwrap()
            .success()
    );
    manager.shutdown();
    run(&settings, true, &file, false);
    let blocked = file.with_file_name(format!("phase7-directory-{}.mkv", std::process::id()));
    std::fs::create_dir(&blocked).unwrap();
    run(&settings, false, &blocked, false);
    std::fs::remove_dir(blocked).unwrap();
    settings.output_mode = OutputMode::Streaming;
    // Choose a currently unused loopback port; no external endpoint is contacted.
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    drop(socket);
    settings.stream_url = format!("rtmp://127.0.0.1:{port}/live/phase7");
    run(&settings, false, &file, false);
    let _ = std::fs::remove_file(file);
}
