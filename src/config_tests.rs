use super::*;

struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust-capture-config-tests-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn stable(&self) -> PathBuf {
        self.0.join("stable").join(NAME)
    }
    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn example() -> Value {
    serde_json::from_str(include_str!("../capture-config.example.json")).unwrap()
}

#[test]
fn valid_config_preserves_existing_values_and_unknown_fields() {
    let dir = TestDir::new();
    let mut document = example();
    document["stream_url"] = json!("rtmps://server/live/TEST-KEY-NOT-FOR-LOGS");
    document["future_setting"] = json!({"preserve": [1, 2, 3]});
    document["scenes"][0]["future_scene_setting"] = json!("keep");
    let path = dir.write(
        "stable/capture-config.json",
        &serde_json::to_vec(&document).unwrap(),
    );
    let mut loaded = ConfigStore::load_at(path.clone(), vec![]);
    assert!(!loaded.store.is_blocked());
    assert!(loaded.message.is_none());
    let known: Settings = serde_json::from_value(document.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&loaded.settings).unwrap(),
        serde_json::to_value(known).unwrap()
    );
    loaded.settings.fps = 60;
    loaded.store.save(&loaded.settings).unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["future_setting"], document["future_setting"]);
    assert_eq!(saved["scenes"][0]["future_scene_setting"], "keep");
    assert_eq!(saved["fps"], 60);
    assert_eq!(saved["output_dir"], document["output_dir"]);
    assert!(
        !serde_json::to_string(&saved)
            .unwrap()
            .contains("TEST-KEY-NOT-FOR-LOGS")
    );
}

#[test]
fn invalid_json_is_never_replaced_by_defaults() {
    let dir = TestDir::new();
    let original = b"{\"stream_url\":\"TOP-SECRET\", invalid}";
    let path = dir.write("stable/capture-config.json", original);
    let mut loaded = ConfigStore::load_at(path.clone(), vec![]);
    assert!(loaded.store.is_blocked());
    assert!(loaded.store.save(&Settings::default()).is_err());
    assert_eq!(fs::read(path).unwrap(), original);
    assert!(!loaded.message.unwrap().contains("TOP-SECRET"));
}

#[test]
fn invalid_field_types_report_no_raw_values_and_preserve_file() {
    let dir = TestDir::new();
    let mut document = example();
    document["fps"] = json!("SECRET-INVALID-VALUE");
    let original = serde_json::to_vec(&document).unwrap();
    let path = dir.write("stable/capture-config.json", &original);
    let loaded = ConfigStore::load_at(path.clone(), vec![]);
    assert!(loaded.store.is_blocked());
    assert!(!loaded.message.unwrap().contains("SECRET-INVALID-VALUE"));
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn legacy_migration_keeps_original_and_relative_paths() {
    let dir = TestDir::new();
    let original = serde_json::to_vec(&example()).unwrap();
    let source = dir.write("old/capture-config.json", &original);
    let loaded = ConfigStore::load_at(dir.stable(), vec![source.clone()]);
    assert!(!loaded.store.is_blocked());
    assert!(loaded.message.unwrap().contains("importada"));
    assert_eq!(fs::read(&source).unwrap(), original);
    assert!(dir.stable().is_file());
    let expected_base = fs::canonicalize(source.parent().unwrap()).unwrap();
    assert_eq!(
        loaded.store.recording_dir(&loaded.settings),
        expected_base.join("recordings")
    );
    assert_eq!(loaded.settings.output_dir, PathBuf::from("recordings"));
    let effective = loaded.store.capture_settings(&loaded.settings);
    if let Overlay::Image { path, .. } = &effective.scenes[0].overlays[1].kind {
        assert_eq!(path, &expected_base.join("assets/logo.png"));
    } else {
        panic!("expected image overlay");
    }
    let reopened = ConfigStore::load_at(dir.stable(), vec![]);
    assert_eq!(
        reopened.store.recording_dir(&reopened.settings),
        expected_base.join("recordings")
    );
}

#[test]
fn invalid_legacy_file_does_not_create_a_new_default_config() {
    let dir = TestDir::new();
    let source = dir.write("old/capture-config.json", b"bad JSON");
    let loaded = ConfigStore::load_at(dir.stable(), vec![source.clone()]);
    assert!(loaded.store.is_blocked());
    assert!(!dir.stable().exists());
    assert_eq!(fs::read(source).unwrap(), b"bad JSON");
}

#[test]
fn multiple_legacy_files_require_an_explicit_choice() {
    let dir = TestDir::new();
    let original = serde_json::to_vec(&example()).unwrap();
    let first = dir.write("first/capture-config.json", &original);
    let second = dir.write("second/capture-config.json", &original);
    let loaded = ConfigStore::load_at(dir.stable(), vec![first.clone(), second.clone()]);
    assert!(loaded.store.is_blocked());
    assert!(!dir.stable().exists());
    assert_eq!(fs::read(first).unwrap(), original);
    assert_eq!(fs::read(second).unwrap(), original);
}

#[test]
fn explicit_migration_selects_one_source_but_never_overwrites_stable_config() {
    let dir = TestDir::new();
    let original = serde_json::to_vec(&example()).unwrap();
    let source = dir.write("chosen/capture-config.json", &original);
    let loaded = ConfigStore::migrate_from(dir.stable(), source.clone());
    assert!(!loaded.store.is_blocked());
    assert!(dir.stable().is_file());
    let stable = fs::read(dir.stable()).unwrap();
    let blocked = ConfigStore::migrate_from(dir.stable(), source.clone());
    assert!(blocked.store.is_blocked());
    assert_eq!(fs::read(dir.stable()).unwrap(), stable);
    assert_eq!(fs::read(source).unwrap(), original);
}

#[test]
fn explicit_missing_source_never_initializes_defaults() {
    let dir = TestDir::new();
    let loaded = ConfigStore::migrate_from(dir.stable(), dir.0.join("missing.json"));
    assert!(loaded.store.is_blocked());
    assert!(!dir.stable().exists());
}

#[test]
fn drive_relative_recording_directory_is_rejected_without_modifying_config() {
    let dir = TestDir::new();
    let mut document = example();
    document["output_dir"] = json!("C:recordings");
    let original = serde_json::to_vec(&document).unwrap();
    let path = dir.write("stable/capture-config.json", &original);
    let loaded = ConfigStore::load_at(path.clone(), vec![]);
    assert!(loaded.store.is_blocked());
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn fresh_config_has_stable_recording_path_and_protected_url() {
    let dir = TestDir::new();
    let loaded = ConfigStore::load_at(dir.stable(), vec![]);
    assert!(loaded.message.is_none());
    assert_eq!(
        loaded.store.recording_dir(&loaded.settings),
        dir.0.join("stable/recordings")
    );
    let saved: Value = serde_json::from_slice(&fs::read(dir.stable()).unwrap()).unwrap();
    assert!(saved["stream_url"].as_str().unwrap().starts_with(PROTECTED));
    assert!(!saved["stream_url"].as_str().unwrap().contains("STREAM_KEY"));
}

#[test]
fn partial_write_failure_keeps_previous_file_and_removes_temp() {
    let dir = TestDir::new();
    let path = dir.write("capture-config.json", b"previous content");
    let result = atomic_write(&path, true, |file| {
        file.write_all(b"partial new content")?;
        Err(io::Error::other("simulated full disk"))
    });
    assert!(result.is_err());
    assert_eq!(fs::read(path).unwrap(), b"previous content");
    assert!(fs::read_dir(&dir.0).unwrap().all(|entry| {
        entry
            .unwrap()
            .path()
            .extension()
            .is_none_or(|ext| ext != "tmp")
    }));
}

#[test]
fn locked_destination_keeps_original_on_replacement_failure() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TestDir::new();
    let path = dir.write("capture-config.json", b"previous content");
    let lock = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    assert!(atomic_write(&path, true, |file| file.write_all(b"new content")).is_err());
    drop(lock);
    assert_eq!(fs::read(path).unwrap(), b"previous content");
}

#[test]
fn external_invalid_edit_is_not_overwritten() {
    let dir = TestDir::new();
    let mut loaded = ConfigStore::load_at(dir.stable(), vec![]);
    fs::write(dir.stable(), b"invalid edit").unwrap();
    assert!(loaded.store.save(&loaded.settings).is_err());
    assert_eq!(fs::read(dir.stable()).unwrap(), b"invalid edit");
}

#[test]
fn second_instance_does_not_overwrite_newer_settings() {
    let dir = TestDir::new();
    let mut first = ConfigStore::load_at(dir.stable(), vec![]);
    let mut second = ConfigStore::load_at(dir.stable(), vec![]);
    first.settings.fps = 60;
    first.store.save(&first.settings).unwrap();
    let current = fs::read(dir.stable()).unwrap();
    assert!(second.store.save(&second.settings).is_err());
    assert_eq!(fs::read(dir.stable()).unwrap(), current);
}

#[test]
fn canonical_config_takes_precedence_over_other_legacy_files() {
    let dir = TestDir::new();
    let mut first = ConfigStore::load_at(dir.stable(), vec![]);
    first.settings.fps = 60;
    first.store.save(&first.settings).unwrap();
    let other = dir.write(
        "elsewhere/capture-config.json",
        &serde_json::to_vec(&example()).unwrap(),
    );
    let reopened = ConfigStore::load_at(dir.stable(), vec![other]);
    assert_eq!(reopened.settings.fps, 60);
    assert_eq!(
        reopened.store.recording_dir(&reopened.settings),
        dir.0.join("stable/recordings")
    );
}

#[test]
fn failed_store_save_preserves_previous_config_and_can_be_retried() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TestDir::new();
    let mut loaded = ConfigStore::load_at(dir.stable(), vec![]);
    let previous = fs::read(dir.stable()).unwrap();
    let lock = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.stable())
        .unwrap();
    loaded.settings.fps = 50;
    assert!(loaded.store.save(&loaded.settings).is_err());
    drop(lock);
    assert_eq!(fs::read(dir.stable()).unwrap(), previous);
    loaded.store.save(&loaded.settings).unwrap();
    let reopened = ConfigStore::load_at(dir.stable(), vec![]);
    assert_eq!(reopened.settings.fps, 50);
}

#[test]
fn dpapi_round_trip_and_corruption_do_not_fall_back_to_plaintext() {
    let url = "rtmps://server/live/TEST-SECRET-KEY";
    let encrypted = protect_url(url).unwrap();
    assert!(!encrypted.contains("TEST-SECRET-KEY"));
    assert_eq!(unprotect_url(&encrypted).unwrap(), url);
    let dir = TestDir::new();
    let mut document = example();
    document["stream_url"] = json!("dpapi:v1:0000");
    let original = serde_json::to_vec(&document).unwrap();
    let path = dir.write("stable/capture-config.json", &original);
    let loaded = ConfigStore::load_at(path.clone(), vec![]);
    assert!(loaded.store.is_blocked());
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn redacts_standalone_key_auth_query_and_percent_decoded_values() {
    let url = "rtmps://user:PASS-SECRET@host/live/KEY%2FSECRET?token=TOKEN-SECRET&other=ABC+DEF";
    let log = format!("{url} KEY%2FSECRET KEY/SECRET PASS-SECRET TOKEN-SECRET ABC DEF ABC+DEF");
    let redacted = redact(&log, url);
    for secret in [
        url,
        "KEY%2FSECRET",
        "KEY/SECRET",
        "PASS-SECRET",
        "TOKEN-SECRET",
        "ABC DEF",
        "ABC+DEF",
    ] {
        assert!(!redacted.contains(secret));
    }
    assert!(!redact("rtmp://other/another-key", url).contains("another-key"));
}

#[test]
fn debug_escaped_keys_are_redacted_too() {
    let url = "rtmp://host/live/KEY\"WITH\\ESCAPES";
    let debug = format!("{:?}", [url, "KEY\"WITH\\ESCAPES"]);
    assert!(!redact(&debug, url).contains("WITH"));
}

#[test]
fn persistence_error_stays_visible_when_preview_status_changes() {
    let visible = status_message(
        Some("Error de guardado: disco lleno"),
        "Previsualización en directo",
        "rtmp://host/live/SECRET",
    );
    assert!(visible.contains("Error de guardado"));
    assert!(visible.contains("Previsualización"));
}
#[test]
fn scene_source_changes_and_selections_survive_restart_with_unknown_fields_attached() {
    use crate::scenes::{self, Dimensions};
    let dir = TestDir::new();
    let mut document = example();
    document["scenes"][0]["future_scene_setting"] = json!("first-scene");
    document["scenes"][0]["overlays"] = json!([
        {"type":"image","path":"first.png","x":10,"y":20,"future_source":"first-image"},
        {"type":"text","text":"Second","x":30,"y":40,"size":36,"future_source":"second-text"}
    ]);
    let path = dir.write(
        "stable/capture-config.json",
        &serde_json::to_vec(&document).unwrap(),
    );
    let mut loaded = ConfigStore::load_at(path.clone(), vec![]);
    assert!(!loaded.store.is_blocked());
    assert!(
        loaded.settings.scenes[0]
            .overlays
            .iter()
            .all(|source| source.visible && !source.locked)
    );
    let copy =
        scenes::duplicate_scene(&mut loaded.settings.scenes, 0, &loaded.settings.target).unwrap();
    loaded.settings.active_scene = copy;
    scenes::rename_scene(&mut loaded.settings.scenes, copy, "Copia guardada").unwrap();
    let scene = &mut loaded.settings.scenes[copy];
    scene.move_source(2, -1).unwrap();
    scene.toggle_visible(1).unwrap();
    scene.toggle_lock(1).unwrap();
    scene.select(2).unwrap();
    scene
        .replace_source(
            2,
            Overlay::Image {
                path: "edited.png".into(),
                x: -15,
                y: 60,
            },
            Some(Dimensions {
                width: 320,
                height: 180,
            }),
        )
        .unwrap();
    loaded.settings.preferred_camera = Some("Missing camera retained".into());
    loaded.settings.preferred_audio = Some("Missing mic retained".into());
    let expected = loaded.settings.clone();
    loaded.store.save(&loaded.settings).unwrap();
    let reloaded = ConfigStore::load_at(path.clone(), vec![]);
    assert!(!reloaded.store.is_blocked());
    assert_eq!(
        serde_json::to_value(&expected).unwrap(),
        serde_json::to_value(&reloaded.settings).unwrap()
    );
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved["scenes"][copy]["overlays"][0]["future_source"],
        "second-text"
    );
    assert_eq!(
        saved["scenes"][copy]["overlays"][1]["future_source"],
        "first-image"
    );
    assert_eq!(saved["scenes"][copy]["overlays"][1]["path"], "edited.png");
    let mut reloaded = reloaded;
    reloaded.settings.scenes[copy].toggle_lock(1).unwrap();
    reloaded.settings.scenes[copy].remove(1).unwrap();
    reloaded.settings.scenes[copy].overlays[0].dimensions = None;
    reloaded.store.save(&reloaded.settings).unwrap();
    let final_load = ConfigStore::load_at(path, vec![]);
    assert_eq!(final_load.settings.scenes[copy].overlays.len(), 1);
    let remaining = &final_load.settings.scenes[copy].overlays[0];
    assert_eq!(remaining.extra["future_source"], "first-image");
    assert!(remaining.dimensions.is_none());
}
#[test]
fn deleted_scene_does_not_inherit_extra_fields_from_the_old_array_position() {
    use crate::scenes;
    let dir = TestDir::new();
    let mut document = example();
    let mut second = document["scenes"][0].clone();
    document["scenes"][0]["first_only"] = json!("must-disappear-with-deleted-scene");
    second["name"] = json!("Second");
    second["second_only"] = json!("keep");
    document["scenes"].as_array_mut().unwrap().push(second);
    let path = dir.write(
        "stable/capture-config.json",
        &serde_json::to_vec(&document).unwrap(),
    );
    let mut loaded = ConfigStore::load_at(path.clone(), vec![]);
    loaded.settings.active_scene = scenes::delete_scene(&mut loaded.settings.scenes, 0).unwrap();
    loaded.store.save(&loaded.settings).unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["scenes"].as_array().unwrap().len(), 1);
    assert!(saved["scenes"][0].get("first_only").is_none());
    assert_eq!(saved["scenes"][0]["second_only"], "keep");
}
#[test]
fn failed_save_does_not_replace_persisted_scene_edits() {
    let dir = TestDir::new();
    let path = dir.write(
        "stable/capture-config.json",
        &serde_json::to_vec(&example()).unwrap(),
    );
    let mut loaded = ConfigStore::load_at(path.clone(), vec![]);
    let before = fs::read(&path).unwrap();
    let mut edited = loaded.settings.clone();
    edited.scenes[0].name = "Not saved".into();
    edited.scenes[0].primary_visible = false;
    // An external writer wins; structural edits must never overwrite that version.
    let external = b"invalid external change";
    fs::write(&path, external).unwrap();
    assert!(loaded.store.save(&edited).is_err());
    assert_eq!(fs::read(&path).unwrap(), external);
    fs::write(&path, before).unwrap();
    let restored = ConfigStore::load_at(path, vec![]);
    assert_ne!(restored.settings.scenes[0].name, "Not saved");
    assert!(restored.settings.scenes[0].primary_visible);
}
