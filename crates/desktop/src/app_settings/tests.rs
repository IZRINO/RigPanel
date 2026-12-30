use std::{fs, os::windows::fs::OpenOptionsExt as _, sync::Mutex};

use super::*;
use winreg::types::FromRegValue;

#[test]
fn absent_and_damaged_preferences_start_with_safe_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("app-settings.json");
    let defaults = AppSettings {
        launch_on_startup: false,
        start_minimized_to_tray: false,
        show_battery_in_taskbar: false,
        close_action: CloseAction::Exit,
        theme: ThemePreference::System,
        developer_mode: false,
        taskbar_battery_mode: TaskbarBatteryMode::Adaptive,
        taskbar_battery_hidden_devices: Vec::new(),
        taskbar_low_battery_threshold: 20,
    };
    assert_eq!(read_settings(&path).unwrap(), defaults);
    for damaged in [
        r#"{ not json"#,
        r#"{"version":2,"launch_on_startup":true,"start_minimized_to_tray":true,"show_battery_in_taskbar":true,"close_action":"minimize_to_tray"}"#,
        r#"{"version":1,"launch_on_startup":true,"start_minimized_to_tray":true,"show_battery_in_taskbar":true,"close_action":"hide"}"#,
    ] {
        fs::write(&path, damaged).unwrap();
        assert!(read_settings(&path).is_err());
        assert_eq!(read_settings(&path).unwrap_or_default(), defaults);
        assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
    }
}

#[test]
fn version_one_without_a_theme_keeps_its_settings_and_follows_system() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("app-settings.json");
    let old = r#"{"version":1,"launch_on_startup":true,"start_minimized_to_tray":true,"show_battery_in_taskbar":true,"close_action":"minimize_to_tray"}"#;
    fs::write(&path, old).unwrap();
    assert_eq!(
        read_settings(&path).unwrap(),
        AppSettings {
            launch_on_startup: true,
            start_minimized_to_tray: true,
            show_battery_in_taskbar: true,
            close_action: CloseAction::MinimizeToTray,
            theme: ThemePreference::System,
            developer_mode: false,
            taskbar_battery_mode: TaskbarBatteryMode::Adaptive,
            taskbar_battery_hidden_devices: Vec::new(),
            taskbar_low_battery_threshold: 20,
        }
    );
    assert_eq!(fs::read_to_string(path).unwrap(), old);
}

struct NoRegistryAccess;

impl Registry for NoRegistryAccess {
    fn read(&self) -> io::Result<RawRunValue> {
        panic!("saving a theme must not read the startup registry");
    }

    fn write(&self, _: Option<&RegValue<'_>>) -> io::Result<()> {
        panic!("saving a theme must not write the startup registry");
    }
}

#[test]
fn each_theme_round_trips_as_version_one_without_accessing_the_registry() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("app-settings.json");
    let store = test_store(path.clone(), Arc::new(NoRegistryAccess));
    let initial = AppSettings {
        launch_on_startup: true,
        start_minimized_to_tray: true,
        show_battery_in_taskbar: true,
        close_action: CloseAction::MinimizeToTray,
        theme: ThemePreference::System,
        developer_mode: false,
        taskbar_battery_mode: TaskbarBatteryMode::Adaptive,
        taskbar_battery_hidden_devices: Vec::new(),
        taskbar_low_battery_threshold: 20,
    };
    prepare_settings(&path, initial.clone())
        .unwrap()
        .persist(&path)
        .unwrap();
    for (theme, name) in [
        (ThemePreference::Light, "light"),
        (ThemePreference::Dark, "dark"),
        (ThemePreference::System, "system"),
    ] {
        let saved = store.apply(Change::Theme(theme), StartupStatus::Minimized);
        assert!(saved.error.is_none());
        assert_eq!(saved.loaded.startup, StartupStatus::Minimized);
        let expected = AppSettings {
            theme,
            ..initial.clone()
        };
        assert_eq!(saved.loaded.settings, expected);
        assert_eq!(read_settings(&path).unwrap(), expected);
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["theme"], name);
    }
    let enabled = store.apply(Change::DeveloperMode(true), StartupStatus::Minimized);
    assert!(enabled.error.is_none());
    assert!(enabled.loaded.settings.developer_mode);
    assert!(read_settings(&path).unwrap().developer_mode);
}

#[derive(Default)]
struct InMemoryRegistry(Mutex<Option<RegValue<'static>>>);

impl Registry for InMemoryRegistry {
    fn read(&self) -> io::Result<Option<RegValue<'static>>> {
        Ok(self.0.lock().unwrap().as_ref().map(owned))
    }

    fn write(&self, value: Option<&RegValue<'_>>) -> io::Result<()> {
        *self.0.lock().unwrap() = value.map(owned);
        Ok(())
    }
}

fn owned(value: &RegValue<'_>) -> RegValue<'static> {
    RegValue {
        vtype: value.vtype.clone(),
        bytes: Cow::Owned(value.bytes.to_vec()),
    }
}

fn test_store(path: PathBuf, registry: Arc<dyn Registry>) -> AppSettingsStore {
    AppSettingsStore {
        path: Some(path),
        registry,
        executable: Some(PathBuf::from(r"C:\Program Files\设备工具\RigPanel.exe")),
    }
}

#[test]
fn startup_and_window_preferences_survive_reopening_the_settings_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("RigPanel").join("app-settings.json");
    let registry = Arc::new(InMemoryRegistry::default());
    let store = test_store(path.clone(), registry.clone());
    let command = || {
        registry
            .read()
            .unwrap()
            .map(|raw| String::from_reg_value(&raw).unwrap())
    };

    assert!(
        store
            .apply(Change::LaunchOnStartup(true), StartupStatus::Off)
            .error
            .is_none()
    );
    assert_eq!(
        command().as_deref(),
        Some(r#""C:\Program Files\设备工具\RigPanel.exe""#),
    );

    assert!(
        store
            .apply(Change::StartMinimizedToTray(true), StartupStatus::Normal)
            .error
            .is_none()
    );
    assert_eq!(
        command().as_deref(),
        Some(r#""C:\Program Files\设备工具\RigPanel.exe" --minimized"#),
    );
    assert!(
        store
            .apply(Change::ShowBatteryInTaskbar(true), StartupStatus::Minimized)
            .error
            .is_none()
    );
    assert!(
        store
            .apply(
                Change::CloseAction(CloseAction::MinimizeToTray),
                StartupStatus::Minimized,
            )
            .error
            .is_none()
    );
    let new_store = test_store(path, registry);
    let saved = new_store.load();
    assert_eq!(saved.startup, StartupStatus::Minimized);
    assert_eq!(
        saved.settings,
        AppSettings {
            launch_on_startup: true,
            start_minimized_to_tray: true,
            show_battery_in_taskbar: true,
            close_action: CloseAction::MinimizeToTray,
            theme: ThemePreference::System,
            developer_mode: false,
            taskbar_battery_mode: TaskbarBatteryMode::Adaptive,
            taskbar_battery_hidden_devices: Vec::new(),
            taskbar_low_battery_threshold: 20,
        },
    );

    let disabled = new_store.apply(Change::LaunchOnStartup(false), saved.startup);
    assert!(disabled.error.is_none());
    assert_eq!(disabled.loaded.startup, StartupStatus::Off);
    assert!(disabled.loaded.settings.start_minimized_to_tray);
    assert_eq!(
        disabled.loaded.settings.close_action,
        CloseAction::MinimizeToTray
    );
}

struct UnwritableRegistry;

impl Registry for UnwritableRegistry {
    fn read(&self) -> io::Result<RawRunValue> {
        Ok(None)
    }

    fn write(&self, _: Option<&RegValue<'_>>) -> io::Result<()> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

#[test]
fn registry_failure_preserves_the_last_saved_preferences() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("app-settings.json");
    let store = test_store(path.clone(), Arc::new(UnwritableRegistry));
    let previous = store.apply(
        Change::CloseAction(CloseAction::MinimizeToTray),
        StartupStatus::Off,
    );
    assert!(previous.error.is_none());
    let before = fs::read(&path).unwrap();

    let failed = store.apply(Change::LaunchOnStartup(true), previous.loaded.startup);
    assert!(failed.error.is_some());
    assert_eq!(failed.loaded.startup, StartupStatus::Off);
    assert_eq!(failed.loaded.settings, previous.loaded.settings);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn sharing_violation_on_final_replace_restores_the_previous_registry_value() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("app-settings.json");
    let registry = Arc::new(InMemoryRegistry::default());
    let store = test_store(path.clone(), registry.clone());
    let original = store.apply(Change::LaunchOnStartup(true), StartupStatus::Off);
    assert!(original.error.is_none());
    let previous_run = registry.read().unwrap();
    let before = fs::read(&path).unwrap();
    // Allow concurrent readers and writes to our temporary file, but hold
    // the existing file open without FILE_SHARE_DELETE to block replacement.
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();

    let failed = store.apply(Change::StartMinimizedToTray(true), original.loaded.startup);
    assert!(failed.error.unwrap().contains("已恢复原自启动项"));
    assert_eq!(failed.loaded.startup, StartupStatus::Normal);
    assert_eq!(failed.loaded.settings, original.loaded.settings);
    assert_eq!(registry.read().unwrap(), previous_run);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    drop(lock);
    assert!(
        store
            .apply(Change::StartMinimizedToTray(true), failed.loaded.startup)
            .error
            .is_none()
    );
}

#[test]
fn current_user_adapter_keeps_other_values_in_the_isolated_test_key() {
    let directory = tempfile::tempdir().unwrap();
    let id = directory.path().file_name().unwrap().to_str().unwrap();
    let key = format!(r"Software\RigPanel-AppSettingsTest-{id}");
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let (test_key, _) = user.create_subkey(&key).unwrap();
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let result = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.0);
            if !std::thread::panicking() {
                result.expect("remove only the isolated registry key");
            }
        }
    }
    let _cleanup = Cleanup(key.clone());
    test_key.set_value("Unrelated", &"keep unchanged").unwrap();
    let path = directory.path().join("app-settings.json");
    let store = test_store(path, Arc::new(CurrentUserRun { key }));

    let started = store.apply(Change::LaunchOnStartup(true), StartupStatus::Off);
    assert!(started.error.is_none());
    assert_eq!(
        test_key.get_value::<String, _>(RUN_VALUE).unwrap(),
        r#""C:\Program Files\设备工具\RigPanel.exe""#
    );
    let disabled = store.apply(Change::LaunchOnStartup(false), started.loaded.startup);
    assert!(disabled.error.is_none());
    assert_eq!(
        test_key.get_raw_value(RUN_VALUE).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        test_key.get_value::<String, _>("Unrelated").unwrap(),
        "keep unchanged"
    );
    drop(test_key);
}

#[test]
fn taskbar_battery_preferences_normalize_round_trip_v1_without_registry_access() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("app-settings.json");
    let raw = r#"{"version":1,"launch_on_startup":false,"start_minimized_to_tray":false,"show_battery_in_taskbar":true,"close_action":"exit","taskbar_battery_mode":"inline","taskbar_battery_hidden_devices":["b","a","b","   "],"taskbar_low_battery_threshold":99}"#;
    fs::write(&path, raw).unwrap();
    let loaded = read_settings(&path).unwrap();
    assert_eq!(loaded.taskbar_battery_mode, TaskbarBatteryMode::Inline);
    assert_eq!(loaded.taskbar_battery_hidden_devices, vec!["a", "b"]);
    assert_eq!(loaded.taskbar_low_battery_threshold, 50);

    let store = test_store(path.clone(), Arc::new(NoRegistryAccess));
    let saved = store.apply(Change::TaskbarLowBatteryThreshold(5), StartupStatus::Normal);
    assert!(saved.error.is_none());
    assert_eq!(saved.loaded.settings.taskbar_low_battery_threshold, 10);

    let saved = store.apply(
        Change::TaskbarBatteryMode(TaskbarBatteryMode::Compact),
        StartupStatus::Normal,
    );
    assert!(saved.error.is_none());
    assert_eq!(
        saved.loaded.settings.taskbar_battery_mode,
        TaskbarBatteryMode::Compact
    );

    let saved = store.apply(
        Change::SetTaskbarDeviceHidden {
            key: "a".into(),
            hidden: false,
        },
        StartupStatus::Normal,
    );
    assert!(saved.error.is_none());
    assert_eq!(
        saved.loaded.settings.taskbar_battery_hidden_devices,
        vec!["b"]
    );

    let saved = store.apply(
        Change::SetTaskbarDeviceHidden {
            key: "c".into(),
            hidden: true,
        },
        StartupStatus::Normal,
    );
    assert!(saved.error.is_none());
    assert_eq!(
        saved.loaded.settings.taskbar_battery_hidden_devices,
        vec!["b", "c"]
    );

    let saved = store.apply(
        Change::SetTaskbarDeviceHidden {
            key: "b".into(),
            hidden: true,
        },
        StartupStatus::Normal,
    );
    assert!(saved.error.is_none());
    assert_eq!(
        saved.loaded.settings.taskbar_battery_hidden_devices,
        vec!["b", "c"]
    );

    let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(json["taskbar_battery_mode"], "compact");
    assert_eq!(json["taskbar_low_battery_threshold"], 10);
    assert_eq!(
        json["taskbar_battery_hidden_devices"],
        serde_json::json!(["b", "c"])
    );
}
