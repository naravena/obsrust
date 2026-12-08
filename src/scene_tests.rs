//! Phase 5 model/composition regression tests. No physical devices are opened.
use crate::{
    config::Settings,
    devices::{self, DiscoveredDevices},
    ffmpeg::build_ffmpeg_args,
    scenes::*,
};
use std::{collections::BTreeSet, path::Path};
fn text(value: &str) -> Overlay {
    Overlay::Text {
        text: value.into(),
        x: 10,
        y: 20,
        size: 32,
    }
}
fn graph(args: &[String]) -> &str {
    &args[args.iter().position(|v| v == "-filter_complex").unwrap() + 1]
}
#[test]
fn scene_crud_preserves_independent_sources_and_a_valid_active_scene() {
    let mut scenes = vec![Scene::default()];
    scenes[0].add(text("Original"));
    rename_scene(&mut scenes, 0, "  Cámara principal  ").unwrap();
    assert_eq!(scenes[0].name, "Cámara principal");
    assert!(rename_scene(&mut scenes, 0, "   ").is_err());
    let index = duplicate_scene(&mut scenes, 0, &CaptureTarget::Desktop).unwrap();
    assert_eq!(index, 1);
    assert_eq!(scenes[1].target, Some(CaptureTarget::Desktop));
    assert_eq!(scenes[1].selected(), Some(1));
    scenes[1].replace_source(1, text("Copia"), None).unwrap();
    assert_eq!(scenes[0].overlays[0].kind, text("Original"));
    let third = duplicate_scene(&mut scenes, 0, &CaptureTarget::Desktop).unwrap();
    assert_ne!(scenes[index].name, scenes[third].name);
    let selected = delete_scene(&mut scenes, third).unwrap();
    assert!(selected < scenes.len());
    delete_scene(&mut scenes, 1).unwrap();
    assert!(delete_scene(&mut scenes, 0).is_err());
}
#[test]
fn order_selection_visibility_and_lock_travel_with_the_source() {
    let mut scene = Scene::default();
    scene.add(text("Abajo"));
    scene.add(text("Arriba"));
    scene.toggle_visible(2).unwrap();
    scene.move_source(2, -1).unwrap();
    assert_eq!(scene.selected(), Some(1));
    assert!(!scene.overlays[0].visible);
    assert_eq!(scene.overlays[0].kind, text("Arriba"));
    scene.toggle_lock(1).unwrap();
    let before = scene.clone();
    assert!(scene.remove(1).is_err());
    assert!(scene.move_source(1, 1).is_err());
    assert!(scene.move_source(2, -1).is_err());
    assert!(scene.replace_source(1, text("No"), None).is_err());
    assert_eq!(before, scene);
    scene.toggle_visible(1).unwrap();
    assert!(scene.visible(1));
    scene.toggle_lock(1).unwrap();
    scene.remove(2).unwrap();
    assert_eq!(scene.selected(), Some(1));
    scene.remove(0).unwrap();
    assert!(!scene.primary_present);
    scene.remove(1).unwrap();
    assert_eq!(scene.selected(), None);
}
#[test]
fn primary_is_a_fixed_background_and_lock_prevents_replacement() {
    let mut scene = Scene::default();
    scene.toggle_lock(0).unwrap();
    assert!(scene.set_primary(CaptureTarget::Desktop).is_err());
    assert!(scene.remove(0).is_err());
    scene.toggle_lock(0).unwrap();
    scene.remove(0).unwrap();
    scene
        .set_primary(CaptureTarget::Camera {
            device: "Webcam".into(),
        })
        .unwrap();
    assert!(scene.primary_present && scene.primary_visible);
    scene.add(text("Capa"));
    assert!(scene.move_source(1, -1).is_err());
    assert!(scene.move_source(0, 1).is_err());
}
#[test]
fn invalid_geometry_or_text_does_not_mutate_a_source() {
    let mut scene = Scene::default();
    scene.add(text("Seguro"));
    let before = scene.clone();
    assert!(
        scene
            .replace_source(
                1,
                Overlay::Camera {
                    device: "A".into(),
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 270
                },
                None
            )
            .is_err()
    );
    assert!(
        scene
            .replace_source(
                1,
                Overlay::Image {
                    path: "x.png".into(),
                    x: 0,
                    y: 0
                },
                Some(Dimensions {
                    width: 9000,
                    height: 20
                })
            )
            .is_err()
    );
    assert!(
        scene
            .replace_source(
                1,
                Overlay::Text {
                    text: "".into(),
                    x: 0,
                    y: 0,
                    size: 36
                },
                None
            )
            .is_err()
    );
    assert_eq!(before, scene);
    assert!(validate_geometry(i32::MIN, 0, 10, 10).is_err());
    assert!(validate_text("% [x]; O'Brien", 36).is_ok());
}
#[test]
fn hidden_sources_are_not_opened_and_indices_still_match_audio() {
    let mut settings = Settings::default();
    let scene = &mut settings.scenes[0];
    scene.target = Some(CaptureTarget::Camera {
        device: "Missing primary".into(),
    });
    scene.primary_visible = false;
    scene.add(Overlay::Camera {
        device: "Missing overlay".into(),
        x: 0,
        y: 0,
        width: 480,
        height: 270,
    });
    scene.overlays[0].visible = false;
    scene.add(Overlay::Image {
        path: "logo.png".into(),
        x: 8,
        y: 16,
    });
    scene.overlays[1].dimensions = Some(Dimensions {
        width: 100,
        height: 80,
    });
    settings.audio_enabled = true;
    settings.audio_devices = vec!["Mic".into()];
    let args = build_ffmpeg_args(
        &settings,
        Some(Path::new("test.mkv")),
        false,
        Some("tcp://127.0.0.1:12345"),
    )
    .unwrap();
    assert!(!args.iter().any(|a| a.contains("Missing")));
    assert!(args.iter().any(|a| a == "color=c=black:s=1280x720:r=30"));
    assert!(graph(&args).contains("[3:v]scale=100:80"));
    assert!(graph(&args).contains("[audio_1][audio_2]amix=inputs=2"));
    assert!(args.windows(2).any(|p| p == ["-re", "-f"]));
}
#[test]
fn reorder_and_geometry_reach_the_composition_but_lock_does_not_change_arguments() {
    let mut settings = Settings::default();
    settings.scenes[0].add(text("A"));
    settings.scenes[0].add(text("B"));
    let before = build_ffmpeg_args(&settings, None, true, None).unwrap();
    settings.scenes[0].toggle_lock(2).unwrap();
    assert_eq!(
        before,
        build_ffmpeg_args(&settings, None, true, None).unwrap()
    );
    settings.scenes[0].toggle_lock(2).unwrap();
    settings.scenes[0].move_source(2, -1).unwrap();
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert!(graph(&args).find("text=B:").unwrap() < graph(&args).find("text=A:").unwrap());
    settings.scenes[0]
        .replace_source(
            1,
            Overlay::Camera {
                device: "Webcam".into(),
                x: -30,
                y: 25,
                width: 640,
                height: 360,
            },
            None,
        )
        .unwrap();
    let args = build_ffmpeg_args(&settings, None, true, None).unwrap();
    assert!(graph(&args).contains("scale=640:360"));
    assert!(graph(&args).contains("overlay=-30:25"));
}
#[test]
fn device_disconnection_is_reported_without_selecting_another_device() {
    let names = vec!["Different camera".into()];
    assert_eq!(devices::preferred_index(&names, Some("My camera")), None);
    assert_eq!(devices::preferred_index(&names, None), Some(0));
    let mut settings = Settings::default();
    settings.scenes[0].target = Some(CaptureTarget::Camera {
        device: "My camera".into(),
    });
    settings.audio_devices = vec!["My mic".into()];
    let inventory = DiscoveredDevices {
        cameras: names,
        audio: vec![],
    };
    let warnings = devices::availability_warnings(&settings, &inventory, &[], &BTreeSet::new());
    assert_eq!(warnings.len(), 2);
    assert!(warnings.iter().any(|v| v.contains("My camera")));
    assert!(warnings.iter().any(|v| v.contains("My mic")));
    let reconnected = DiscoveredDevices {
        cameras: vec!["My camera".into()],
        audio: vec!["My mic".into()],
    };
    assert!(
        devices::availability_warnings(&settings, &reconnected, &[], &BTreeSet::new()).is_empty()
    );
}
#[test]
fn removed_monitor_and_missing_image_are_reported_but_valid_crop_is_not() {
    let mut settings = Settings::default();
    settings.scenes[0].target = Some(CaptureTarget::Region {
        x: -1920,
        y: 0,
        width: 1920,
        height: 1080,
    });
    settings.scenes[0].add(Overlay::Image {
        path: "lost.png".into(),
        x: 0,
        y: 0,
    });
    let inventory = DiscoveredDevices::default();
    let missing = BTreeSet::from(["lost.png".into()]);
    let warnings = devices::availability_warnings(&settings, &inventory, &[], &missing);
    assert_eq!(warnings.len(), 2);
    let screens = vec![CaptureTarget::Region {
        x: -1920,
        y: 0,
        width: 1920,
        height: 1080,
    }];
    assert!(
        devices::availability_warnings(&settings, &inventory, &screens, &BTreeSet::new())
            .is_empty()
    );
}

#[test]
#[ignore = "Requiere RUST_CAPTURE_TEST_FFMPEG; composición sintética, sin hardware"]
fn ffmpeg_synthetic_composition_renders_image_text_visibility_and_geometry() {
    use crate::ffmpeg_process::{ProcessManager, ProcessOptions};
    use std::{
        io::Read,
        process::{Command, Stdio},
        sync::{Arc, Mutex},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    let exe = std::env::var_os("RUST_CAPTURE_TEST_FFMPEG")
        .expect("Indica un FFmpeg local, no se descarga ninguno");
    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let fixture = Fixture(std::env::temp_dir().join(format!(
            "rust-capture-phase5-{}-{}.bmp",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
    // Uncompressed 2×2 BMP: red pixels, with DWORD row padding.
    let mut bmp = vec![0u8; 70];
    bmp[0..2].copy_from_slice(b"BM");
    bmp[2..6].copy_from_slice(&70u32.to_le_bytes());
    bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
    bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp[18..22].copy_from_slice(&2i32.to_le_bytes());
    bmp[22..26].copy_from_slice(&2i32.to_le_bytes());
    bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
    for offset in [54, 57, 62, 65] {
        bmp[offset + 2] = 255;
    }
    std::fs::write(&fixture.0, bmp).unwrap();
    let render = |settings: &Settings| {
        let mut args = build_ffmpeg_args(settings, None, true, None).unwrap();
        let output = args.iter().position(|arg| arg == "-map").unwrap();
        args.splice(output..output, ["-frames:v".into(), "1".into()]);
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = bytes.clone();
        let log = Arc::new(Mutex::new(Vec::new()));
        let diagnostics = log.clone();
        let manager = ProcessManager::default();
        let executable = exe.clone();
        let mut options = ProcessOptions::new(false, None);
        options.runtime_limit = Some(Duration::from_secs(10));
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
                move |mut stdout| {
                    stdout.read_to_end(&mut sink.lock().unwrap()).unwrap();
                },
                move |mut stderr| {
                    stderr
                        .read_to_end(&mut diagnostics.lock().unwrap())
                        .unwrap();
                },
            )
            .unwrap();
        let outcome = process.result.recv_blocking().unwrap();
        manager.shutdown();
        assert!(
            outcome.error.is_none() && outcome.status.is_some_and(|s| s.success()),
            "{}",
            String::from_utf8_lossy(&log.lock().unwrap())
        );
        let bytes = bytes.lock().unwrap().clone();
        assert_eq!(bytes.len(), 1280 * 720 * 4);
        bytes
    };
    let mut settings = Settings::default();
    settings.scenes[0].primary_present = false;
    settings.scenes[0].add(Overlay::Image {
        path: fixture.0.clone(),
        x: 32,
        y: 32,
    });
    settings.scenes[0].overlays[0].dimensions = Some(Dimensions {
        width: 96,
        height: 64,
    });
    settings.scenes[0].add(Overlay::Text {
        text: "Fase 5: 50% — O'Brien [x], a; b \\ á".into(),
        x: 200,
        y: 150,
        size: 32,
    });
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        bytes[(y * 1280 + x) * 4..(y * 1280 + x) * 4 + 3].to_vec()
    };
    let frame = render(&settings);
    assert!(pixel(&frame, 40, 40)[2] > 240 && pixel(&frame, 40, 40)[0] < 8);
    assert!(
        frame
            .chunks_exact(4)
            .enumerate()
            .any(|(i, p)| i / 1280 > 140 && p[0] > 100 && p[1] > 100 && p[2] > 100)
    );
    settings.scenes[0].toggle_visible(1).unwrap();
    let hidden = render(&settings);
    assert_eq!(pixel(&hidden, 40, 40), [0, 0, 0]);
    settings.scenes[0].toggle_visible(1).unwrap();
    settings.scenes[0]
        .replace_source(
            1,
            Overlay::Image {
                path: fixture.0.clone(),
                x: 100,
                y: 100,
            },
            Some(Dimensions {
                width: 64,
                height: 32,
            }),
        )
        .unwrap();
    let moved = render(&settings);
    assert_eq!(pixel(&moved, 40, 40), [0, 0, 0]);
    assert!(pixel(&moved, 110, 110)[2] > 240 && pixel(&moved, 110, 110)[0] < 8);
}
