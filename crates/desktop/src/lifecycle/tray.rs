use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ptr::{null, null_mut, without_provenance},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicIsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use gpui_kit::{App, Hsla, Window, component::ThemeMode};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NIM_SETVERSION, NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
            Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CREATESTRUCTW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
            DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, FLASHW_ALL, FLASHWINFO,
            FlashWindowEx, GWLP_USERDATA, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, HICON,
            ICONINFO, IMAGE_ICON, IsIconic, IsWindowVisible, LR_DEFAULTCOLOR, LoadImageW,
            MB_ICONWARNING, MB_OK, MF_STRING, MessageBoxW, PBT_APMSUSPEND, PostMessageW,
            RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SW_HIDE, SW_RESTORE,
            SW_SHOW, SW_SHOWNA, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TPM_NONOTIFY,
            TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, UnregisterClassW, WM_APP, WM_CLOSE,
            WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY, WM_NULL,
            WM_POWERBROADCAST, WM_SETTINGCHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE},
};

use rigpanel_platform::{Connection, DeviceCategory};

use crate::{
    app_settings::{AppSettings, CloseAction, TaskbarBatteryMode},
    panel::battery::{BatteryDeviceSnapshot, BatterySource},
    taskbar_battery::{
        ConnectionBadge, DensityPreference, DeviceIconKind, TaskbarBatteryHost, TaskbarDeviceEntry,
        TaskbarWidgetConfig, TaskbarWidgetEvent, TelemetrySource,
    },
    theme::{BatteryTone, Palette, battery_tone_with_threshold, clamp_low_battery_threshold},
};

use super::{
    acknowledge_wake, hide_if_tray_reachable, hides_on_close,
    instance::{PrimaryInstance, REQUEST_WAKE, SHOW_WINDOW, wide},
    starts_hidden,
};

const TRAY_CALLBACK: u32 = WM_APP + 0x127;
const HIDE_WINDOW: u32 = WM_APP + 0x129;
const TASKBAR_WIDGET_EVENT: u32 = WM_APP + 0x12b;
const ICON_ID: u32 = 1;
const OPEN_ITEM: usize = 1;
const EXIT_ITEM: usize = 2;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

#[cfg(test)]
use crate::panel::battery::Readout;

#[cfg(test)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TrayPresentation {
    pub(crate) shows_battery_icon: bool,
    pub(crate) tooltip: String,
}

#[cfg(test)]
impl TrayPresentation {
    pub(crate) fn resolve(show_battery_in_taskbar: bool, readout: Option<&Readout>) -> Self {
        let battery = readout
            .filter(|_| show_battery_in_taskbar)
            .filter(|reading| reading.percent <= 100);
        let tip = tooltip(battery);
        let len = tip.iter().position(|&unit| unit == 0).unwrap_or(tip.len());
        Self {
            shows_battery_icon: battery.is_some(),
            tooltip: String::from_utf16_lossy(&tip[..len]),
        }
    }

    pub(crate) fn resolve_multi(
        show_battery_in_taskbar: bool,
        snapshots: &[BatteryDeviceSnapshot],
        hidden: &[String],
        low_threshold: u8,
    ) -> Self {
        if !show_battery_in_taskbar {
            let tip = tooltip_multi(None, 0);
            let len = tip.iter().position(|&unit| unit == 0).unwrap_or(tip.len());
            return Self {
                shows_battery_icon: false,
                tooltip: String::from_utf16_lossy(&tip[..len]),
            };
        }
        let picked = pick_primary_snapshot(snapshots, hidden, low_threshold);
        let (primary, total) = match picked {
            Some((snap, total)) => (Some(snap), total),
            None => (None, 0),
        };
        let tip = tooltip_multi(primary, total);
        let len = tip.iter().position(|&unit| unit == 0).unwrap_or(tip.len());
        Self {
            shows_battery_icon: primary.is_some(),
            tooltip: String::from_utf16_lossy(&tip[..len]),
        }
    }
}

pub(crate) fn to_widget_config(settings: &AppSettings) -> TaskbarWidgetConfig {
    let density = match settings.taskbar_battery_mode {
        TaskbarBatteryMode::Adaptive => DensityPreference::Adaptive,
        TaskbarBatteryMode::Inline => DensityPreference::Inline,
        TaskbarBatteryMode::Compact => DensityPreference::Compact,
    };
    TaskbarWidgetConfig {
        enabled: settings.show_battery_in_taskbar,
        density,
        low_battery_threshold: clamp_low_battery_threshold(settings.taskbar_low_battery_threshold),
        hidden_logical_keys: settings.taskbar_battery_hidden_devices.clone(),
    }
}

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

pub(crate) fn to_widget_entries(snapshots: &[BatteryDeviceSnapshot]) -> Vec<TaskbarDeviceEntry> {
    to_widget_entries_at(snapshots, current_epoch_ms())
}

fn to_widget_entries_at(
    snapshots: &[BatteryDeviceSnapshot],
    now_epoch_ms: u64,
) -> Vec<TaskbarDeviceEntry> {
    snapshots
        .iter()
        .filter(|snap| snap.percent <= 100)
        .map(|snap| {
            let icon = match snap.category {
                DeviceCategory::Mouse => DeviceIconKind::Mouse,
                DeviceCategory::Keyboard => DeviceIconKind::Keyboard,
                DeviceCategory::AudioBox => DeviceIconKind::AudioBox,
                DeviceCategory::DacAmp => DeviceIconKind::DacAmp,
            };
            let connection = match snap.connection {
                Connection::Usb | Connection::UsbTypeC | Connection::UsbTypeCAudioBox => {
                    ConnectionBadge::Usb
                }
                Connection::Wireless24g => ConnectionBadge::Wireless24g,
                Connection::Ble => ConnectionBadge::Ble,
            };
            let source = match snap.source {
                BatterySource::Push => TelemetrySource::Push,
                BatterySource::FallbackPoll => TelemetrySource::FallbackPoll,
            };
            let short_name = if snap.short_name.trim().is_empty() {
                snap.name.clone()
            } else {
                snap.short_name.clone()
            };
            TaskbarDeviceEntry {
                logical_key: snap.logical_key(),
                plugin_id: snap.plugin_id.clone(),
                name: snap.name.clone(),
                short_name,
                icon,
                connection,
                percent: snap.percent,
                charging: snap.charging,
                power_saving: snap.power_saving,
                voltage_mv: snap.voltage_mv,
                source,
                age_secs: now_epoch_ms.saturating_sub(snap.updated_at_epoch_ms) / 1_000,
            }
        })
        .collect()
}

#[derive(Clone)]
pub(crate) struct Lifecycle(Rc<Host>);

impl Lifecycle {
    pub(crate) fn new(primary: &PrimaryInstance, settings: AppSettings) -> Self {
        Self(Rc::new(Host::new(primary.class(), settings)))
    }

    pub(crate) fn tray_unavailable(&self) -> bool {
        !self.0.state.tray_available.get()
    }

    pub(crate) fn shutdown(&self) {
        self.0.destroy_window();
    }

    pub(crate) fn starts_hidden(&self, requested: bool) -> bool {
        let settings = self.0.state.settings.borrow();
        starts_hidden(
            requested,
            settings.launch_on_startup,
            settings.start_minimized_to_tray,
            !self.tray_unavailable(),
        )
    }

    pub(crate) fn attach_window(&self, window: &Window, cx: &App, starts_hidden: bool) {
        let state = &self.0.state;
        if let Ok(raw) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(raw) = raw.as_raw()
        {
            state.main_window.set(raw.hwnd.get() as HWND);
        }
        if state.main_window.get().is_null() {
            state.remove_tray();
            if starts_hidden {
                window.activate_window();
            }
        }
        // GPUI retains the requested bounds until the first activation of a window
        // created with show=false. Let it apply those bounds on that first reveal.
        if starts_hidden {
            let handle = window.window_handle();
            let mut app = cx.to_async();
            let executor = cx.foreground_executor().clone();
            state.first_reveal.replace(Some(Box::new(move || {
                executor
                    .spawn(async move {
                        let _ = handle.update(&mut app, |_, window, _| window.activate_window());
                    })
                    .detach();
            })));
        }
        let host = self.clone();
        window.on_window_should_close(cx, move |_, _| host.0.state.should_close());
        if state.exiting.get() {
            state.exit();
        } else if state.pending_open.replace(false) {
            unsafe { PostMessageW(state.hwnd.get(), SHOW_WINDOW, 0, 0) };
        }
    }

    pub(crate) fn set_settings(&self, settings: AppSettings) {
        let state = &self.0.state;
        let (tray_changed, widget_changed) = {
            let previous = state.settings.borrow();
            let tray_changed = previous.show_battery_in_taskbar != settings.show_battery_in_taskbar
                || previous.taskbar_battery_hidden_devices
                    != settings.taskbar_battery_hidden_devices
                || previous.taskbar_low_battery_threshold != settings.taskbar_low_battery_threshold;
            let widget_changed =
                tray_changed || previous.taskbar_battery_mode != settings.taskbar_battery_mode;
            (tray_changed, widget_changed)
        };
        state.settings.replace(settings);
        if tray_changed {
            state.update_tray();
        }
        if widget_changed {
            state.sync_taskbar_widget();
        }
    }

    pub(crate) fn set_settings_saving(&self, saving: bool) {
        let state = &self.0.state;
        if state.settings_saving.replace(saving) && !saving && state.pending_close.get() {
            state.request_close();
        }
    }

    pub(crate) fn set_on_hide(&self, callback: impl Fn() + 'static) {
        self.0.state.on_hide.replace(Some(Box::new(callback)));
    }

    pub(crate) fn set_on_open_device(&self, callback: impl Fn(String) + 'static) {
        self.0
            .state
            .on_open_device
            .replace(Some(Box::new(callback)));
    }

    pub(crate) fn set_on_system_paused(&self, callback: impl Fn(bool) + 'static) {
        self.0
            .state
            .on_system_paused
            .replace(Some(Box::new(callback)));
    }

    pub(crate) fn set_battery(&self, snapshots: &[BatteryDeviceSnapshot]) {
        let state = &self.0.state;
        let filtered: Vec<BatteryDeviceSnapshot> = snapshots
            .iter()
            .filter(|snap| snap.percent <= 100)
            .cloned()
            .collect();
        if *state.snapshots.borrow() != filtered {
            let entries = state
                .settings
                .borrow()
                .show_battery_in_taskbar
                .then(|| to_widget_entries(&filtered));
            state.snapshots.replace(filtered);
            if let Some(entries) = entries {
                state.update_tray();
                if let Some(host) = state.taskbar_widget.borrow_mut().as_mut() {
                    host.set_entries(entries);
                }
            }
        }
    }
}

struct Host {
    module: HINSTANCE,
    class: Vec<u16>,
    state: Box<State>,
}

impl Host {
    fn new(class: &[u16], settings: AppSettings) -> Self {
        let module = unsafe { GetModuleHandleW(null()) };
        let state = Box::new(State {
            hwnd: Cell::new(null_mut()),
            main_window: Cell::new(null_mut()),
            taskbar_created: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
            settings: RefCell::new(settings),
            taskbar_mode: Cell::new(taskbar_mode()),
            main_icon: Icon::application(module),
            snapshots: RefCell::new(Vec::new()),
            tray_available: Cell::new(false),
            pending_open: Cell::new(false),
            pending_close: Cell::new(false),
            settings_saving: Cell::new(false),
            exiting: Cell::new(false),
            menu_open: Cell::new(false),
            first_reveal: RefCell::new(None),
            on_hide: RefCell::new(None),
            on_open_device: RefCell::new(None),
            on_system_paused: RefCell::new(None),
            widget_events: Arc::new(Mutex::new(VecDeque::new())),
            widget_notify_hwnd: Arc::new(AtomicIsize::new(0)),
            taskbar_widget: RefCell::new(None),
            // Never attach to the real Explorer taskbar inside unit/smoke test binaries.
            allow_taskbar_widget: !cfg!(test),
        });
        let mut host = Self {
            module,
            class: Vec::new(),
            state,
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        if unsafe { RegisterClassW(&wc) } == 0 {
            return host;
        }
        host.class = class.to_vec();
        // An invisible top-level window also receives Explorer's TaskbarCreated broadcast.
        // State is boxed at a stable address until DestroyWindow returns.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                module,
                (&raw const *host.state).cast(),
            )
        };
        host.state.hwnd.set(hwnd);
        if !hwnd.is_null() {
            host.state
                .widget_notify_hwnd
                .store(hwnd as isize, Ordering::Release);
        }
        host.state.register_tray();
        if !hwnd.is_null() {
            host.state.sync_taskbar_widget();
        }
        host
    }

    fn destroy_window(&self) {
        // Tear down the taskbar widget worker before destroying the tray HWND so no
        // background callbacks can fire into a dead window.
        self.state.shutdown_taskbar_widget();
        let hwnd = self.state.hwnd.get();
        if !hwnd.is_null() {
            self.state.remove_tray();
            self.state.hwnd.set(null_mut());
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DestroyWindow(hwnd);
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.destroy_window();
        if !self.class.is_empty() {
            unsafe { UnregisterClassW(self.class.as_ptr(), self.module) };
        }
    }
}

type OpenDeviceCallback = RefCell<Option<Box<dyn Fn(String)>>>;
type SystemPausedCallback = RefCell<Option<Box<dyn Fn(bool)>>>;

struct State {
    hwnd: Cell<HWND>,
    main_window: Cell<HWND>,
    taskbar_created: u32,
    settings: RefCell<AppSettings>,
    taskbar_mode: Cell<ThemeMode>,
    main_icon: Option<Icon>,
    snapshots: RefCell<Vec<BatteryDeviceSnapshot>>,
    tray_available: Cell<bool>,
    pending_open: Cell<bool>,
    pending_close: Cell<bool>,
    settings_saving: Cell<bool>,
    exiting: Cell<bool>,
    menu_open: Cell<bool>,
    first_reveal: RefCell<Option<Box<dyn FnOnce()>>>,
    on_hide: RefCell<Option<Box<dyn Fn()>>>,
    on_open_device: OpenDeviceCallback,
    on_system_paused: SystemPausedCallback,
    widget_events: Arc<Mutex<VecDeque<TaskbarWidgetEvent>>>,
    widget_notify_hwnd: Arc<AtomicIsize>,
    taskbar_widget: RefCell<Option<TaskbarBatteryHost>>,
    allow_taskbar_widget: bool,
}

impl State {
    fn sync_taskbar_widget(&self) {
        let config = to_widget_config(&self.settings.borrow());
        if !config.enabled {
            if let Ok(mut queue) = self.widget_events.lock() {
                queue.clear();
            }
            let dropped = self.taskbar_widget.take();
            drop(dropped);
            return;
        }
        if !self.allow_taskbar_widget || self.exiting.get() || self.hwnd.get().is_null() {
            return;
        }
        if let Some(host) = self.taskbar_widget.borrow_mut().as_mut() {
            host.set_config(config);
            return;
        }
        let entries = to_widget_entries(&self.snapshots.borrow());
        let events = Arc::clone(&self.widget_events);
        let notify_hwnd = Arc::clone(&self.widget_notify_hwnd);
        let mut host = TaskbarBatteryHost::new(config, move |event| {
            if let Ok(mut queue) = events.lock() {
                queue.push_back(event);
            }
            let raw = notify_hwnd.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    PostMessageW(raw as HWND, TASKBAR_WIDGET_EVENT, 0, 0);
                }
            }
        });
        host.set_entries(entries);
        self.taskbar_widget.replace(Some(host));
    }

    fn shutdown_taskbar_widget(&self) {
        self.widget_notify_hwnd.store(0, Ordering::Release);
        if let Ok(mut queue) = self.widget_events.lock() {
            queue.clear();
        }
        let dropped = self.taskbar_widget.take();
        drop(dropped);
    }

    fn open_device(&self, plugin_id: String) {
        self.open(true);
        if let Some(callback) = self.on_open_device.borrow().as_ref() {
            callback(plugin_id);
        }
    }

    fn drain_widget_events(&self) {
        let events: Vec<TaskbarWidgetEvent> = {
            let Ok(mut queue) = self.widget_events.lock() else {
                return;
            };
            queue.drain(..).collect()
        };
        if self.exiting.get()
            || self.hwnd.get().is_null()
            || self.widget_notify_hwnd.load(Ordering::Acquire) == 0
        {
            return;
        }
        for event in events {
            match event {
                TaskbarWidgetEvent::OpenDevice { plugin_id } => {
                    self.open_device(plugin_id);
                }
                TaskbarWidgetEvent::SystemPausedChanged(paused) => {
                    if let Some(callback) = self.on_system_paused.borrow().as_ref() {
                        callback(paused);
                    }
                }
            }
        }
    }

    fn notify_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd.get(),
            uID: ICON_ID,
            ..Default::default()
        }
    }

    fn presentation(&self) -> Option<(NOTIFYICONDATAW, Option<Icon>)> {
        let base = self.main_icon.as_ref()?;
        let mut data = self.notify_data();
        let settings = self.settings.borrow();
        let snapshots = self.snapshots.borrow();
        let picked = settings
            .show_battery_in_taskbar
            .then(|| {
                pick_primary_snapshot(
                    &snapshots,
                    &settings.taskbar_battery_hidden_devices,
                    settings.taskbar_low_battery_threshold,
                )
            })
            .flatten();
        let (primary, total) = match picked {
            Some((snap, total)) => (Some(snap), total),
            None => (None, 0),
        };
        let icon = primary.and_then(|snap| {
            Icon::battery(
                snap.percent,
                snap.charging,
                settings.taskbar_low_battery_threshold,
                self.taskbar_mode.get(),
            )
        });
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = TRAY_CALLBACK;
        data.hIcon = icon.as_ref().unwrap_or(base).0;
        data.szTip = tooltip_multi(primary, total);
        Some((data, icon))
    }

    fn register_tray(&self) {
        if self.hwnd.get().is_null() {
            return;
        }
        let Some((mut data, _icon)) = self.presentation() else {
            return;
        };
        if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
            return;
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) } == 0 {
            self.remove_tray();
            return;
        }
        self.tray_available.set(true);
        #[cfg(test)]
        record_smoke_tray_state(_icon.is_some(), &data.szTip);
    }

    fn remove_tray(&self) {
        self.tray_available.set(false);
        if !self.hwnd.get().is_null() {
            unsafe { Shell_NotifyIconW(NIM_DELETE, &self.notify_data()) };
        }
    }

    fn update_tray(&self) -> bool {
        // Keep the generated icon alive until the Shell has copied it.
        if self.tray_available.get()
            && let Some((data, _icon)) = self.presentation()
        {
            if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) } == 0 {
                self.tray_available.set(false);
                self.register_tray();
                self.recover_hidden_window();
            } else {
                #[cfg(test)]
                record_smoke_tray_state(_icon.is_some(), &data.szTip);
            }
        }
        self.tray_available.get()
    }

    fn recover_hidden_window(&self) {
        let window = self.main_window.get();
        if !self.tray_available.get()
            && !window.is_null()
            && unsafe { IsWindowVisible(window) } == 0
        {
            // A failed tray registration leaves the taskbar window as the recovery path.
            unsafe { PostMessageW(self.hwnd.get(), SHOW_WINDOW, 1, 0) };
        }
    }

    fn should_close(&self) -> bool {
        // A quiet close still gives the settings and Run commit time to finish.
        if self.settings_saving.get() {
            self.pending_close.set(true);
            return false;
        }
        self.pending_close.set(false);
        if !self.exiting.get()
            && hides_on_close(
                self.settings.borrow().close_action == CloseAction::MinimizeToTray,
                self.tray_available.get(),
            )
            && unsafe { PostMessageW(self.hwnd.get(), HIDE_WINDOW, 0, 0) } != 0
        {
            return false;
        }
        self.exiting.set(true);
        self.main_window.set(null_mut());
        true
    }

    fn accept_wake(&self) -> bool {
        // Only acknowledge from a live window. Defer changing visibility to the usual
        // posted message to avoid reentering GPUI during a synchronous cross-process call.
        acknowledge_wake(
            self.exiting.get() || self.pending_close.get(),
            !self.main_window.get().is_null(),
            || unsafe { PostMessageW(self.hwnd.get(), SHOW_WINDOW, 0, 0) != 0 },
        )
    }

    fn open(&self, activate: bool) {
        if self.exiting.get() {
            return;
        }
        let window = self.main_window.get();
        if window.is_null() {
            self.pending_open.set(true);
            return;
        }
        let first_reveal = self.first_reveal.take();
        if let Some(reveal) = first_reveal {
            reveal();
            return;
        }
        unsafe {
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_RESTORE);
            } else if IsWindowVisible(window) == 0 {
                ShowWindow(window, if activate { SW_SHOW } else { SW_SHOWNA });
            }
            if activate && SetForegroundWindow(window) == 0 {
                FlashWindowEx(&FLASHWINFO {
                    cbSize: size_of::<FLASHWINFO>() as u32,
                    hwnd: window,
                    dwFlags: FLASHW_ALL,
                    uCount: 1,
                    dwTimeout: 0,
                });
            }
        }
    }

    fn hide(&self) {
        let window = self.main_window.get();
        if window.is_null() || self.exiting.get() {
            return;
        }
        let still_open = || self.main_window.get() == window && !self.exiting.get();
        // Verify the icon is still registered immediately before removing the taskbar window.
        // Updating the existing presentation also attempts to re-register after Explorer loss.
        let hidden = hide_if_tray_reachable(
            || self.update_tray(),
            || {
                if still_open() {
                    unsafe { ShowWindow(window, SW_HIDE) };
                }
            },
        );
        if hidden {
            if let Some(on_hide) = self.on_hide.borrow().as_ref() {
                on_hide();
            }
        } else if still_open() {
            self.recover_hidden_window();
            unsafe {
                MessageBoxW(
                    window,
                    wide("Windows 无法显示 RigPanel 托盘图标，窗口已保留。").as_ptr(),
                    wide("系统托盘不可用").as_ptr(),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }

    fn exit(&self) {
        self.exiting.set(true);
        self.request_close();
    }

    fn request_close(&self) {
        let window = self.main_window.get();
        if !window.is_null() {
            // Through GPUI's usual close path, including the last-window quit callback.
            unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
        }
    }

    fn menu(&self, coords: WPARAM) {
        if self.menu_open.replace(true) {
            return;
        }
        let menu = unsafe { CreatePopupMenu() };
        let hwnd = self.hwnd.get();
        let mut selected = 0;
        if !menu.is_null() {
            let mut point = POINT {
                x: i32::from(coords as i16),
                y: i32::from((coords >> 16) as i16),
            };
            unsafe {
                if point.x == -1 && point.y == -1 {
                    GetCursorPos(&mut point);
                }
                let open = AppendMenuW(menu, MF_STRING, OPEN_ITEM, wide("打开 RigPanel").as_ptr());
                let exit = AppendMenuW(menu, MF_STRING, EXIT_ITEM, wide("退出 RigPanel").as_ptr());
                if open != 0 && exit != 0 {
                    SetForegroundWindow(hwnd);
                    selected = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
                        point.x,
                        point.y,
                        0,
                        hwnd,
                        null(),
                    ) as usize;
                    PostMessageW(hwnd, WM_NULL, 0, 0);
                }
                DestroyMenu(menu);
            }
        }
        self.menu_open.set(false);
        match selected {
            OPEN_ITEM => self.open(true),
            EXIT_ITEM => self.exit(),
            _ => {}
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let creation = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, creation.lpCreateParams as isize) };
    }
    // SAFETY: Pointer comes from Host::new, and Host destroys the HWND before
    // freeing State. All messages run on the owning desktop thread.
    let state = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State).as_ref() };
    match (message, state) {
        (WM_NCDESTROY, _) => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        }
        (WM_CLOSE, Some(state)) => {
            state.exit();
            return 0;
        }
        (WM_POWERBROADCAST, Some(_)) if wparam == PBT_APMSUSPEND as usize => {
            crate::lifecycle::trigger_macro_release_all(
                rigpanel_platform::MacroReleaseReason::PowerSuspend,
            );
            return 1;
        }
        (REQUEST_WAKE, Some(state)) => return state.accept_wake() as LRESULT,
        (SHOW_WINDOW, Some(state)) => {
            state.open(wparam == 0);
            return 0;
        }
        (HIDE_WINDOW, Some(state)) => {
            state.hide();
            return 0;
        }
        (TASKBAR_WIDGET_EVENT, Some(state)) => {
            state.drain_widget_events();
            return 0;
        }
        (TRAY_CALLBACK, Some(state)) => {
            // With NOTIFYICON_VERSION_4, the event is the low word of lParam
            // and the 16-bit notification icon ID is the high word.
            if state.tray_available.get() && ((lparam as u32) >> 16) == ICON_ID {
                match lparam as u16 as u32 {
                    NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        state.open(true);
                    }
                    WM_CONTEXTMENU => state.menu(wparam),
                    _ => {}
                }
            }
            return 0;
        }
        (WM_SETTINGCHANGE, Some(state)) => {
            if is_theme_setting_change(lparam) {
                let next = taskbar_mode();
                if state.taskbar_mode.replace(next) != next
                    && state.settings.borrow().show_battery_in_taskbar
                    && !state.snapshots.borrow().is_empty()
                {
                    state.update_tray();
                }
            }
            return 0;
        }
        (message, Some(state)) if message != 0 && message == state.taskbar_created => {
            state.taskbar_mode.set(taskbar_mode());
            state.tray_available.set(false);
            state.register_tray();
            state.recover_hidden_window();
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

#[cfg(test)]
fn record_smoke_tray_state(battery_icon: bool, tip: &[u16; 128]) {
    let Some(path) =
        std::env::var_os("RIGPANEL_SMOKE_TRAY_STATE_FILE").filter(|value| !value.is_empty())
    else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    let Some(parent) = path.parent() else {
        return;
    };
    let len = tip.iter().position(|&unit| unit == 0).unwrap_or(tip.len());
    let text = String::from_utf16_lossy(&tip[..len]);
    let Ok(bytes) = serde_json::to_vec(&serde_json::json!({
        "battery_icon": battery_icon,
        "tooltip": text,
    })) else {
        return;
    };
    let _ = std::fs::create_dir_all(parent);
    if let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent) {
        use std::io::Write as _;
        if temp.write_all(&bytes).is_ok() {
            let _ = temp.persist(&path);
        }
    }
}

fn severity_rank(tone: BatteryTone) -> u8 {
    match tone {
        BatteryTone::Critical => 0,
        BatteryTone::Low => 1,
        BatteryTone::Charging => 2,
        BatteryTone::Normal => 3,
    }
}

fn pick_primary_snapshot<'a>(
    snapshots: &'a [BatteryDeviceSnapshot],
    hidden: &[String],
    low_threshold: u8,
) -> Option<(&'a BatteryDeviceSnapshot, usize)> {
    let mut visible_count = 0usize;
    let mut best: Option<(&'a BatteryDeviceSnapshot, (u8, u8, String))> = None;
    for snap in snapshots {
        if snap.percent > 100 {
            continue;
        }
        let key = snap.logical_key();
        if hidden.iter().any(|entry| entry == &key) {
            continue;
        }
        visible_count += 1;
        let tone = battery_tone_with_threshold(snap.percent, snap.charging, low_threshold)
            .unwrap_or(BatteryTone::Normal);
        let rank = (severity_rank(tone), snap.percent, key);
        if best.as_ref().is_none_or(|(_, best_rank)| rank < *best_rank) {
            best = Some((snap, rank));
        }
    }
    best.map(|(snap, _)| (snap, visible_count))
}

fn format_tip_with_tail(device: &str, tail: &str) -> [u16; 128] {
    let mut tip = [0; 128];
    let tail_length = tail.encode_utf16().count();
    let mut cursor = 0;
    for letter in device.chars().filter(|letter| !letter.is_control()) {
        let length = letter.len_utf16();
        if cursor + length + tail_length >= tip.len() {
            break;
        }
        letter.encode_utf16(&mut tip[cursor..cursor + length]);
        cursor += length;
    }
    for (cell, letter) in tip[cursor..].iter_mut().zip(tail.encode_utf16()) {
        *cell = letter;
    }
    tip
}

fn tooltip_multi(primary: Option<&BatteryDeviceSnapshot>, total_visible: usize) -> [u16; 128] {
    match primary {
        Some(snap) if total_visible > 1 => {
            let tail = format!(
                " · {}% · {} 等 {} 台",
                snap.percent,
                snap.charging_label(),
                total_visible
            );
            format_tip_with_tail(&snap.name, &tail)
        }
        Some(snap) => {
            let tail = format!(" · {}% · {}", snap.percent, snap.charging_label());
            format_tip_with_tail(&snap.name, &tail)
        }
        None => {
            let mut tip = [0; 128];
            for (cell, letter) in tip.iter_mut().zip("RigPanel".encode_utf16()) {
                *cell = letter;
            }
            tip
        }
    }
}

#[cfg(test)]
fn tooltip(battery: Option<&Readout>) -> [u16; 128] {
    if let Some(battery) = battery {
        let tail = format!(" · {}% · {}", battery.percent, battery.charging_label());
        format_tip_with_tail(&battery.device, &tail)
    } else {
        tooltip_multi(None, 0)
    }
}

struct Icon(HICON);

fn taskbar_mode_from_registry(system_uses_light_theme: Option<u32>) -> ThemeMode {
    if system_uses_light_theme == Some(1) {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    }
}

fn taskbar_mode() -> ThemeMode {
    const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    let value = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(PERSONALIZE, KEY_QUERY_VALUE)
        .and_then(|key| key.get_value::<u32, _>("SystemUsesLightTheme"))
        .ok();
    taskbar_mode_from_registry(value)
}

fn is_theme_setting_change(lparam: LPARAM) -> bool {
    if lparam == 0 {
        return true;
    }
    let ptr = lparam as *const u16;
    let mut len = 0usize;
    unsafe {
        while len < 64 && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        String::from_utf16_lossy(slice).eq_ignore_ascii_case("ImmersiveColorSet")
    }
}

fn argb(color: Hsla) -> u32 {
    let rgb = color.to_rgb();
    let byte = |channel: f32| (channel * 255.).round() as u8;
    0xff00_0000
        | (u32::from(byte(rgb.r)) << 16)
        | (u32::from(byte(rgb.g)) << 8)
        | u32::from(byte(rgb.b))
}

#[cfg(test)]
fn luminance(color: Hsla) -> f32 {
    let rgb = color.to_rgb();
    let linear = |component: f32| {
        let c = (component * 255.).round() / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
}

#[cfg(test)]
fn contrast_ratio(fg: Hsla, bg: Hsla) -> f32 {
    let a = luminance(fg);
    let b = luminance(bg);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn battery_fill_hsla(percent: u8, charging: bool, low_threshold: u8, mode: ThemeMode) -> Hsla {
    let p = Palette::for_mode(mode);
    let tone = battery_tone_with_threshold(percent, charging, low_threshold)
        .unwrap_or(BatteryTone::Normal);
    p.battery_color(tone)
}

#[cfg(test)]
fn battery_fill(percent: u8, charging: bool, mode: ThemeMode) -> u32 {
    argb(battery_fill_hsla(
        percent,
        charging,
        crate::theme::DEFAULT_LOW_BATTERY_THRESHOLD,
        mode,
    ))
}

/// Uniform bolt glyph (`p.ink`) paired with a high-contrast 1px halo so the
/// charging bolt never splits or vanishes around 50% fill (`fill_end ≈ 16`).
fn charging_bolt_colors(p: Palette) -> (Hsla, Hsla) {
    let halo = if p.mode.is_dark() {
        p.frame
    } else {
        p.surface_top
    };
    (p.ink, halo)
}

impl Icon {
    fn application(module: HINSTANCE) -> Option<Self> {
        // The same executable resource is used by GPUI's Windows window class.
        let handle = unsafe {
            LoadImageW(
                module,
                without_provenance(1),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            )
        };
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn battery(percent: u8, charging: bool, low_threshold: u8, mode: ThemeMode) -> Option<Self> {
        const SIZE: i32 = 32;
        let p = Palette::for_mode(mode);
        let bitmap = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let color = unsafe {
            CreateDIBSection(
                null_mut(),
                &bitmap,
                DIB_RGB_COLORS,
                &mut bits,
                null_mut(),
                0,
            )
        };
        if color.is_null() {
            return None;
        }
        // The 32-bit top-down DIB has no row padding. Packed colors are AARRGGBB.
        let pixels = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u32>(), 32 * 32) };
        pixels.fill(0);
        let fill_end = 6 + (usize::from(percent) * 19).div_ceil(100);
        let fill_hsla = battery_fill_hsla(percent, charging, low_threshold, mode);
        let fill = argb(fill_hsla);
        let plate = argb(p.surface);
        let outline = if percent == 0 { fill } else { argb(p.ink) };
        let rect = |x: usize, y: usize, w: usize, h: usize| (x..x + w, y..y + h);
        for (color, (xs, ys)) in [
            (plate, rect(1, 6, 28, 20)),
            (plate, rect(28, 10, 4, 12)),
            (outline, rect(3, 8, 24, 16)),
            (outline, rect(27, 12, 3, 8)),
            (plate, rect(5, 10, 20, 12)),
            (fill, rect(6, 11, fill_end - 6, 10)),
        ] {
            for y in ys {
                pixels[y * 32 + xs.start..y * 32 + xs.end].fill(color);
            }
        }
        if charging {
            let (bolt_hsla, halo_hsla) = charging_bolt_colors(p);
            let bolt = argb(bolt_hsla);
            let halo = argb(halo_hsla);
            const BOLT_SEGMENTS: [(usize, usize, usize); 4] =
                [(16, 9, 3), (14, 12, 4), (12, 15, 8), (15, 18, 3)];
            for (x, y, width) in BOLT_SEGMENTS {
                for row in y.saturating_sub(1)..(y + 4).min(32) {
                    let start = x.saturating_sub(1);
                    let end = (x + width + 1).min(32);
                    pixels[row * 32 + start..row * 32 + end].fill(halo);
                }
            }
            for (x, y, width) in BOLT_SEGMENTS {
                for row in y..y + 3 {
                    pixels[row * 32 + x..row * 32 + x + width].fill(bolt);
                }
            }
        }
        let mask_bits = [0u8; 128];
        let mask = unsafe { CreateBitmap(SIZE, SIZE, 1, 1, mask_bits.as_ptr().cast()) };
        let icon = if mask.is_null() {
            null_mut()
        } else {
            let icon = unsafe {
                CreateIconIndirect(&ICONINFO {
                    fIcon: 1,
                    hbmMask: mask,
                    hbmColor: color,
                    ..Default::default()
                })
            };
            unsafe { DeleteObject(mask) };
            icon
        };
        unsafe { DeleteObject(color) };
        if icon.is_null() {
            None
        } else {
            Some(Self(icon))
        }
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe { DestroyIcon(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tip_text(reading: Option<&Readout>) -> String {
        let tip = tooltip(reading);
        String::from_utf16(tip.split(|unit| *unit == 0).next().unwrap()).unwrap()
    }

    #[test]
    fn battery_colors_distinguish_warning_danger_and_charging() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let p = Palette::for_mode(mode);
            assert_eq!(battery_fill(0, false, mode), argb(p.danger));
            assert_eq!(battery_fill(10, false, mode), argb(p.danger));
            assert_eq!(battery_fill(10, true, mode), argb(p.danger));
            assert_eq!(battery_fill(11, false, mode), argb(p.warning_mark));
            assert_eq!(battery_fill(20, false, mode), argb(p.warning_mark));
            assert_eq!(battery_fill(20, true, mode), argb(p.warning_mark));
            assert_eq!(battery_fill(21, false, mode), argb(p.muted));
            assert_eq!(battery_fill(21, true, mode), argb(p.online));
            assert_eq!(battery_fill(82, true, mode), argb(p.online));
            let (bolt, halo) = charging_bolt_colors(p);
            assert!(
                contrast_ratio(bolt, halo) >= 12.0,
                "{mode:?} charging bolt/halo contrast too low"
            );
        }
    }

    #[test]
    fn tray_tooltip_names_the_device_and_charging_state_or_returns_to_brand() {
        let mut battery = Readout {
            device: "测试无线鼠标".into(),
            percent: 18,
            charging: false,
        };
        assert_eq!(tip_text(Some(&battery)), "测试无线鼠标 · 18% · 未充电");
        battery.charging = true;
        assert_eq!(tip_text(Some(&battery)), "测试无线鼠标 · 18% · 充电中");
        assert_eq!(tip_text(None), "RigPanel");
    }

    #[test]
    fn tray_tooltip_preserves_a_complete_percentage_with_long_unicode_names() {
        let battery = Readout {
            device: "🔋".repeat(100),
            percent: 100,
            charging: true,
        };
        let text = tip_text(Some(&battery));
        assert!(text.ends_with(" · 100% · 充电中"));
        assert!(text.encode_utf16().count() < 128);
    }

    #[test]
    fn tray_presentation_enforces_switch_and_valid_readout_gate() {
        let valid_charging = Readout {
            device: "测试无线鼠标".into(),
            percent: 82,
            charging: true,
        };
        let valid_discharging = Readout {
            device: "测试无线鼠标".into(),
            percent: 18,
            charging: false,
        };
        let invalid_percent = Readout {
            device: "测试无线鼠标".into(),
            percent: 101,
            charging: false,
        };

        assert_eq!(
            TrayPresentation::resolve(false, Some(&valid_charging)),
            TrayPresentation {
                shows_battery_icon: false,
                tooltip: "RigPanel".into(),
            }
        );
        assert_eq!(
            TrayPresentation::resolve(true, None),
            TrayPresentation {
                shows_battery_icon: false,
                tooltip: "RigPanel".into(),
            }
        );
        assert_eq!(
            TrayPresentation::resolve(true, Some(&invalid_percent)),
            TrayPresentation {
                shows_battery_icon: false,
                tooltip: "RigPanel".into(),
            }
        );
        assert_eq!(
            TrayPresentation::resolve(true, Some(&valid_charging)),
            TrayPresentation {
                shows_battery_icon: true,
                tooltip: "测试无线鼠标 · 82% · 充电中".into(),
            }
        );
        assert_eq!(
            TrayPresentation::resolve(true, Some(&valid_discharging)),
            TrayPresentation {
                shows_battery_icon: true,
                tooltip: "测试无线鼠标 · 18% · 未充电".into(),
            }
        );
    }

    #[test]
    fn taskbar_mode_falls_back_to_dark_when_registry_key_is_absent_or_zero() {
        assert_eq!(taskbar_mode_from_registry(Some(1)), ThemeMode::Light);
        assert_eq!(taskbar_mode_from_registry(Some(0)), ThemeMode::Dark);
        assert_eq!(taskbar_mode_from_registry(None), ThemeMode::Dark);
    }

    #[test]
    fn multi_device_tray_picks_highest_severity_respects_hidden_and_bounds_tooltip() {
        use crate::panel::battery::BatterySource;
        use rigpanel_platform::{Connection, DeviceCategory, LogicalDeviceId};

        let make = |id: &str, name: &str, percent: u8, charging: bool| BatteryDeviceSnapshot {
            logical_device: LogicalDeviceId::new(id),
            plugin_id: id.into(),
            subdevice_slot: None,
            name: name.into(),
            short_name: name.into(),
            category: DeviceCategory::Mouse,
            connection: Connection::Wireless24g,
            percent,
            charging,
            power_saving: false,
            voltage_mv: None,
            source: BatterySource::Push,
            updated_at_epoch_ms: 1_000,
        };
        let high = make("a.mouse", "鼠标", 85, true);
        let low = make("b.kb", "键盘", 25, true);
        let critical = make("c.hs", "耳机", 8, false);
        let all = [high, low, critical];

        let res = TrayPresentation::resolve_multi(true, &all, &[], 30);
        assert!(res.shows_battery_icon);
        assert_eq!(res.tooltip, "耳机 · 8% · 未充电 等 3 台");

        // Hide critical -> low (25% charging under 30% threshold) beats high (85% charging).
        let res = TrayPresentation::resolve_multi(true, &all, &["c.hs".into()], 30);
        assert_eq!(res.tooltip, "键盘 · 25% · 充电中 等 2 台");

        // Hide all -> brand fallback.
        let res = TrayPresentation::resolve_multi(
            true,
            &all,
            &["a.mouse".into(), "b.kb".into(), "c.hs".into()],
            30,
        );
        assert!(!res.shows_battery_icon);
        assert_eq!(res.tooltip, "RigPanel");

        // Long Unicode names keep full suffix under 128 UTF-16 code units.
        let long = [
            make("x.long", &"🔋".repeat(100), 12, false),
            make("y.other", "B", 90, false),
        ];
        let res = TrayPresentation::resolve_multi(true, &long, &[], 20);
        assert!(res.tooltip.ends_with(" · 12% · 未充电 等 2 台"));
        assert!(res.tooltip.encode_utf16().count() < 128);
    }

    #[test]
    fn to_widget_helpers_map_all_variants_and_clamp_age_and_invalid_percent() {
        use rigpanel_platform::LogicalDeviceId;

        let settings = AppSettings {
            show_battery_in_taskbar: true,
            taskbar_battery_mode: TaskbarBatteryMode::Compact,
            taskbar_low_battery_threshold: 5,
            taskbar_battery_hidden_devices: vec!["hid.mouse".into()],
            ..AppSettings::default()
        };
        let cfg = to_widget_config(&settings);
        assert!(cfg.enabled);
        assert_eq!(cfg.density, DensityPreference::Compact);
        assert_eq!(cfg.low_battery_threshold, 10);
        assert_eq!(cfg.hidden_logical_keys, vec!["hid.mouse".to_string()]);

        let make = |id: &str,
                    short_name: &str,
                    category: DeviceCategory,
                    connection: Connection,
                    source: BatterySource,
                    percent: u8,
                    updated_at_epoch_ms: u64| BatteryDeviceSnapshot {
            logical_device: LogicalDeviceId::new(id),
            plugin_id: id.into(),
            subdevice_slot: None,
            name: format!("Name {id}"),
            short_name: short_name.into(),
            category,
            connection,
            percent,
            charging: true,
            power_saving: true,
            voltage_mv: Some(3920),
            source,
            updated_at_epoch_ms,
        };
        let snaps = vec![
            make(
                "m",
                "",
                DeviceCategory::Mouse,
                Connection::Usb,
                BatterySource::Push,
                80,
                10_000,
            ),
            make(
                "k",
                "KB",
                DeviceCategory::Keyboard,
                Connection::UsbTypeC,
                BatterySource::FallbackPoll,
                60,
                19_500,
            ),
            make(
                "a",
                "Box",
                DeviceCategory::AudioBox,
                Connection::UsbTypeCAudioBox,
                BatterySource::Push,
                40,
                20_000,
            ),
            make(
                "d",
                "DAC",
                DeviceCategory::DacAmp,
                Connection::Ble,
                BatterySource::FallbackPoll,
                20,
                25_000,
            ),
            make(
                "w",
                "24G",
                DeviceCategory::Mouse,
                Connection::Wireless24g,
                BatterySource::Push,
                55,
                15_000,
            ),
            make(
                "bad",
                "Bad",
                DeviceCategory::Mouse,
                Connection::Ble,
                BatterySource::Push,
                101,
                15_000,
            ),
        ];

        let entries = to_widget_entries_at(&snaps, 22_000);
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].short_name, "Name m");
        assert_eq!(entries[0].icon, DeviceIconKind::Mouse);
        assert_eq!(entries[0].connection, ConnectionBadge::Usb);
        assert_eq!(entries[0].source, TelemetrySource::Push);
        assert_eq!(entries[0].age_secs, 12);
        assert!(entries[0].power_saving);
        assert_eq!(entries[0].voltage_mv, Some(3920));

        assert_eq!(entries[1].icon, DeviceIconKind::Keyboard);
        assert_eq!(entries[1].connection, ConnectionBadge::Usb);
        assert_eq!(entries[1].source, TelemetrySource::FallbackPoll);
        assert_eq!(entries[1].age_secs, 2);

        assert_eq!(entries[2].icon, DeviceIconKind::AudioBox);
        assert_eq!(entries[2].connection, ConnectionBadge::Usb);
        assert_eq!(entries[2].age_secs, 2);

        assert_eq!(entries[3].icon, DeviceIconKind::DacAmp);
        assert_eq!(entries[3].connection, ConnectionBadge::Ble);
        assert_eq!(entries[3].age_secs, 0);

        assert_eq!(entries[4].connection, ConnectionBadge::Wireless24g);
        assert_eq!(entries[4].age_secs, 7);
    }

    #[test]
    fn end_to_end_settings_monitor_controller_surface_bridge() {
        use std::time::Instant;

        use rigpanel_platform::{
            BatteryReading, ConnectionEpoch, Dashboard, DirectAuthorizationEpoch, HidTopologyEpoch,
            LogicalDeviceId, MatchRole, ModelRow, PeripheralPushEvent, PeripheralPushPayload,
            PowerSource, SubDeviceDescriptor, TelemetryEvent, UsbId,
        };

        use crate::panel::battery::Monitor;
        use crate::taskbar_battery::controller::{
            TaskbarController, WidgetVisibility, WidthHysteresis, build_strip_projection,
        };
        use crate::taskbar_battery::layout::{
            ClassicEnv, Fonts, LabeledRect, ShellEnv, ShellKind, solve_layout,
        };
        use crate::taskbar_battery::model::{
            BatterySeverity, FrameInsets, Rect, TaskbarEdge, WidgetPalette, scale_px,
        };
        use crate::taskbar_battery::surface::{HIT_TEST_ALPHA_FLOOR, RenderOutcome, StripRenderer};

        struct FixedFonts;
        impl Fonts for FixedFonts {
            fn measure_text(&self, text: &str, _dpi: u32, px_size: f32) -> (u32, u32) {
                (
                    (text.chars().count() as u32) * (px_size * 0.62).ceil() as u32,
                    px_size.ceil() as u32,
                )
            }
        }

        fn make_row(
            plugin_id: &str,
            name: &str,
            category: DeviceCategory,
            conn: Connection,
        ) -> ModelRow {
            let mut row =
                Monitor::bridge_model(plugin_id, name, category, PowerSource::Battery, 1, false);
            row.short_name = name.into();
            row.connection = conn;
            row.content_sha256 = Some("b".repeat(64));
            row.hid_interface = Some(0);
            row.hid_topology = Some(HidTopologyEpoch::fixture([1, 2, 3, 4, 5, 6, 7, 8]));
            row.direct_available.settings.read = true;
            row.direct_available.background_battery = true;
            row.direct_permissions.settings.read = true;
            row.direct_permissions.background_battery = true;
            row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
            row
        }

        fn assert_premultiplied_and_painted(renderer: &StripRenderer, label: &str) {
            for (idx, px) in renderer
                .surface
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
            {
                let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
                assert!(
                    b <= a && g <= a && r <= a,
                    "{label}: pixel {idx} violates premultiplied BGRA ({b}, {g}, {r}, {a})"
                );
            }
            let painted = renderer
                .surface
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] > HIT_TEST_ALPHA_FLOOR)
                .count();
            assert!(
                painted > 20,
                "{label}: expected rendered pixels, got {painted}"
            );
        }

        let win10_env = |light_taskbar: bool| ShellEnv {
            os_build: 19_045,
            taskbar_edge: TaskbarEdge::Bottom,
            taskbar_rect: Rect::new(0, 1040, 1920, 1080),
            monitor_rect: Rect::new(0, 0, 1920, 1080),
            work_area: Rect::new(0, 0, 1920, 1040),
            dpi: 96,
            light_taskbar,
            auto_hide_tucked: false,
            fullscreen_active: false,
            system_paused: false,
            explorer_generation: 1,
            shell_kind: ShellKind::Classic(ClassicEnv {
                child_rects: vec![
                    LabeledRect::new("MSTaskListWClass", Rect::new(160, 1040, 800, 1080)),
                    LabeledRect::new("TrayNotifyWnd", Rect::new(1680, 1040, 1920, 1080)),
                ],
            }),
        };

        // 1. Default-off AppSettings spawns zero threads and projects empty/disabled state.
        let default_settings = AppSettings::default();
        assert!(!default_settings.show_battery_in_taskbar);
        let off_cfg = to_widget_config(&default_settings);
        assert!(!off_cfg.enabled);
        let lazy_host = TaskbarBatteryHost::new(off_cfg.clone(), |_| {});
        assert!(!lazy_host.is_running());
        assert!(lazy_host.last_error().is_none());

        // 2. Build multi-device Monitor: 1-to-N receiver + dual-mode dedup + push update.
        let mut receiver = make_row(
            "example.receiver",
            "Receiver",
            DeviceCategory::Mouse,
            Connection::Wireless24g,
        );
        receiver.telemetry.match_role = MatchRole::Receiver;
        receiver.telemetry.sub_device_probe = true;
        receiver.direct_permissions.background_battery = false;

        let shared_dual = LogicalDeviceId::new("example.dual");
        let mut dual_usb = make_row(
            "example.dual.usb",
            "Dual Mouse",
            DeviceCategory::Mouse,
            Connection::Usb,
        );
        dual_usb.telemetry.logical_device = Some(shared_dual.clone());
        dual_usb.connection_epoch = Some(ConnectionEpoch::fixture(2));

        let mut dual_wireless = make_row(
            "example.dual.rf",
            "Dual Mouse",
            DeviceCategory::Mouse,
            Connection::Wireless24g,
        );
        dual_wireless.vendor_id = 0x2002;
        dual_wireless.hid_topology = Some(HidTopologyEpoch::fixture([2, 2, 3, 4, 5, 6, 7, 8]));
        dual_wireless.telemetry.logical_device = Some(shared_dual);
        dual_wireless.telemetry.push_report_aliases = vec!["events".into()];
        dual_wireless.connection_epoch = Some(ConnectionEpoch::fixture(3));

        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![receiver.clone(), dual_usb, dual_wireless.clone()],
        };

        let mut monitor = Monitor::default();
        assert!(monitor.bridge_poll_table(
            &dashboard,
            |row| match row.connection {
                Connection::Usb | Connection::Wireless24g => BatteryReading::new(50, false).ok(),
                _ => None,
            },
            10_000,
        ));
        // Push updates dual-mode winner to 9% charging (must stay Critical, never green!).
        let push_update = PeripheralPushEvent {
            plugin_id: dual_wireless.plugin_id.clone(),
            collection_alias: "events".into(),
            usb: UsbId {
                vid: dual_wireless.vendor_id,
                pid: dual_wireless.product_id,
            },
            subdevice_slot: 0,
            attachment: [2, 2, 3, 4, 5, 6, 7, 8],
            payload: PeripheralPushPayload::Telemetry(TelemetryEvent::Battery(
                BatteryReading::new(9, true).unwrap(),
            )),
        };
        assert!(monitor.bridge_apply_push(Some(&dashboard), &push_update, 15_000));

        // 1-to-N receiver sub-devices: mouse-a (25% charging under 30% => Low),
        // hidden-kb (5% => filtered out), headset-c (70% discharging => Normal).
        let sub_mouse = SubDeviceDescriptor {
            slot: 1,
            logical_device: LogicalDeviceId::with_discriminator("example.receiver", "mouse-a"),
            display_name: "Mouse A".into(),
            online: true,
        };
        let sub_hidden = SubDeviceDescriptor {
            slot: 2,
            logical_device: LogicalDeviceId::with_discriminator("example.receiver", "hidden-kb"),
            display_name: "Hidden KB".into(),
            online: true,
        };
        let sub_normal = SubDeviceDescriptor {
            slot: 3,
            logical_device: LogicalDeviceId::with_discriminator("example.receiver", "headset-c"),
            display_name: "Headset C".into(),
            online: true,
        };
        assert!(monitor.bridge_apply_sub_devices(
            &receiver,
            &[sub_mouse.clone(), sub_hidden.clone(), sub_normal.clone()],
            |_| Some(DirectAuthorizationEpoch::fixture(1)),
            |desc| match desc.slot {
                1 => BatteryReading::new(25, true).ok(),
                2 => BatteryReading::new(5, false).ok(),
                3 => BatteryReading::new(70, false).ok(),
                _ => None,
            },
            12_000,
        ));

        let snapshots = monitor.taskbar_snapshots();
        assert_eq!(snapshots.len(), 4);

        // Disabled config on populated entries produces empty layout & hidden state.
        let mut controller = TaskbarController::new(off_cfg.clone());
        let initial_entries = to_widget_entries_at(&snapshots, 20_000);
        assert_eq!(to_widget_entries(&snapshots).len(), initial_entries.len());
        controller.set_entries(initial_entries.clone());
        let mut hysteresis = WidthHysteresis::default();
        let off_layout = solve_layout(
            &initial_entries,
            controller.config(),
            &win10_env(false),
            &FixedFonts,
            &mut hysteresis,
            1,
            None,
            FrameInsets::default(),
            Instant::now(),
        );
        assert_eq!(off_layout.visibility, WidgetVisibility::HiddenNoEntries);
        assert!(off_layout.strip_rect.is_none());

        // 3. Enabled custom AppSettings -> controller -> render model -> premultiplied BGRA surface.
        let enabled_settings = AppSettings {
            show_battery_in_taskbar: true,
            taskbar_battery_mode: TaskbarBatteryMode::Inline,
            taskbar_low_battery_threshold: 30,
            taskbar_battery_hidden_devices: vec!["example.receiver/hidden-kb".into()],
            ..AppSettings::default()
        };
        let cfg = to_widget_config(&enabled_settings);
        controller.set_config(cfg.clone());
        let projected = controller.projected();
        let keys: Vec<&str> = projected
            .iter()
            .map(|p| p.entry.logical_key.as_str())
            .collect();
        // Hidden device excluded; dual-mode deduplicated to one entry; sorted Critical > Low > Normal.
        assert_eq!(
            keys,
            vec![
                "example.dual",
                "example.receiver/mouse-a",
                "example.receiver/headset-c",
            ]
        );
        assert_eq!(projected[0].entry.connection, ConnectionBadge::Wireless24g);
        assert_eq!(projected[0].entry.source, TelemetrySource::Push);
        assert_eq!(projected[0].entry.age_secs, 5);
        assert_eq!(projected[1].entry.age_secs, 8);
        assert_eq!(projected[2].entry.age_secs, 8);

        // Severity parity with theme::battery_tone_with_threshold (charging <= threshold is NEVER green).
        for item in projected {
            let tone = battery_tone_with_threshold(
                item.entry.percent,
                item.entry.charging,
                cfg.low_battery_threshold,
            )
            .expect("valid percent");
            let expected = match tone {
                BatteryTone::Critical => BatterySeverity::Critical,
                BatteryTone::Low => BatterySeverity::Low,
                BatteryTone::Charging => BatterySeverity::Charging,
                BatteryTone::Normal => BatterySeverity::Normal,
            };
            assert_eq!(item.severity, expected);
            assert_ne!(
                expected,
                BatterySeverity::Charging,
                "device {} charging at {}% under {}% threshold must not be green",
                item.entry.logical_key,
                item.entry.percent,
                cfg.low_battery_threshold
            );
        }
        assert_eq!(projected[0].severity, BatterySeverity::Critical);
        assert_eq!(projected[1].severity, BatterySeverity::Low);
        assert_eq!(projected[2].severity, BatterySeverity::Normal);

        let mut renderer = StripRenderer::new();
        let mut active_rect = None;
        for light in [false, true] {
            let palette = WidgetPalette::for_taskbar(light);
            assert_eq!(
                palette.severity_mark(BatterySeverity::Critical),
                palette.danger
            );
            assert_eq!(palette.severity_mark(BatterySeverity::Low), palette.warning);

            let layout = solve_layout(
                &initial_entries,
                controller.config(),
                &win10_env(light),
                &FixedFonts,
                &mut hysteresis,
                1,
                None,
                FrameInsets::default(),
                Instant::now(),
            );
            assert_eq!(layout.visibility, WidgetVisibility::Visible);
            let rect = layout.strip_rect.expect("visible strip rect");
            active_rect = Some(rect);
            let out = renderer.render(
                rect.width() as u32,
                rect.height() as u32,
                96,
                light,
                layout.vertical,
                &layout.projection,
            );
            assert_eq!(out, RenderOutcome::Rendered);
            assert_premultiplied_and_painted(&renderer, if light { "light" } else { "dark" });
        }

        // 4. Revoke sub-device + disconnect wireless dual-mode -> evicted immediately from rendered surface.
        let prev_pixels = renderer.surface.pixels.clone();
        let disconnect = PeripheralPushEvent {
            plugin_id: dual_wireless.plugin_id.clone(),
            collection_alias: "events".into(),
            usb: UsbId {
                vid: dual_wireless.vendor_id,
                pid: dual_wireless.product_id,
            },
            subdevice_slot: 0,
            attachment: [2, 2, 3, 4, 5, 6, 7, 8],
            payload: PeripheralPushPayload::Telemetry(TelemetryEvent::WirelessConnected {
                connected: false,
                mode: None,
            }),
        };
        assert!(monitor.bridge_apply_push(Some(&dashboard), &disconnect, 21_000));
        assert!(monitor.bridge_apply_sub_devices(
            &receiver,
            &[sub_mouse.clone(), sub_hidden.clone(), sub_normal.clone()],
            |id| {
                (id.discriminator.as_deref() != Some("mouse-a"))
                    .then(|| DirectAuthorizationEpoch::fixture(1))
            },
            |desc| match desc.slot {
                2 => BatteryReading::new(5, false).ok(),
                3 => BatteryReading::new(70, false).ok(),
                _ => panic!("revoked sub-device must not be read"),
            },
            21_000,
        ));
        let evicted_entries = to_widget_entries_at(&monitor.taskbar_snapshots(), 22_000);
        controller.set_entries(evicted_entries.clone());
        assert_eq!(controller.projected().len(), 1);
        assert_eq!(
            controller.projected()[0].entry.logical_key,
            "example.receiver/headset-c"
        );
        let evicted_projection = build_strip_projection(
            controller.projected(),
            crate::taskbar_battery::controller::CollapseMode::Inline,
        );
        let rect = active_rect.expect("rect from previous render");
        assert_eq!(
            renderer.render(
                scale_px(rect.width(), 96) as u32,
                scale_px(rect.height(), 96) as u32,
                96,
                true,
                false,
                &evicted_projection,
            ),
            RenderOutcome::Rendered
        );
        assert_premultiplied_and_painted(&renderer, "evicted");
        assert_ne!(
            renderer.surface.pixels, prev_pixels,
            "evicting devices must update rendered surface pixels"
        );

        // 5. Reconcile empty dashboard + disable setting -> empty projection and hidden widget.
        assert!(monitor.bridge_reconcile(Some(&Dashboard {
            connected_models: Vec::new(),
            devices: Vec::new(),
        })));
        let empty_entries = to_widget_entries_at(&monitor.taskbar_snapshots(), 23_000);
        controller.set_entries(empty_entries.clone());
        controller.set_config(off_cfg);
        assert!(controller.projected().is_empty());
        let final_layout = solve_layout(
            &empty_entries,
            controller.config(),
            &win10_env(false),
            &FixedFonts,
            &mut hysteresis,
            1,
            None,
            FrameInsets::default(),
            Instant::now(),
        );
        assert_eq!(final_layout.visibility, WidgetVisibility::HiddenNoEntries);
        assert!(final_layout.strip_rect.is_none());
    }
}
