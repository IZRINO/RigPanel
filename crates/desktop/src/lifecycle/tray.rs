use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut, without_provenance},
    rc::Rc,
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
            MB_ICONWARNING, MB_OK, MF_STRING, MessageBoxW, PostMessageW, RegisterClassW,
            RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW,
            SW_SHOWNA, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TPM_NONOTIFY,
            TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, UnregisterClassW, WM_APP, WM_CLOSE,
            WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY, WM_NULL,
            WM_SETTINGCHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE},
};

use crate::{
    app_settings::{AppSettings, CloseAction},
    panel::battery::BatteryDeviceSnapshot,
    theme::{BatteryTone, Palette, battery_tone_with_threshold},
};

use super::{
    acknowledge_wake, hide_if_tray_reachable, hides_on_close,
    instance::{PrimaryInstance, REQUEST_WAKE, SHOW_WINDOW, wide},
    starts_hidden,
};

const TRAY_CALLBACK: u32 = WM_APP + 0x127;
const HIDE_WINDOW: u32 = WM_APP + 0x129;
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
        let changed = {
            let previous = state.settings.borrow();
            previous.show_battery_in_taskbar != settings.show_battery_in_taskbar
                || previous.taskbar_battery_hidden_devices
                    != settings.taskbar_battery_hidden_devices
                || previous.taskbar_low_battery_threshold != settings.taskbar_low_battery_threshold
        };
        state.settings.replace(settings);
        if changed {
            state.update_tray();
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

    pub(crate) fn show_and_focus_main_window(&self) {
        self.0.state.open(true);
    }

    #[allow(dead_code)]
    pub(crate) fn open_device(&self, plugin_id: String) {
        self.show_and_focus_main_window();
        if let Some(callback) = self.0.state.on_open_device.borrow().as_ref() {
            callback(plugin_id);
        }
    }

    pub(crate) fn set_battery(&self, snapshots: &[BatteryDeviceSnapshot]) {
        let state = &self.0.state;
        let filtered: Vec<BatteryDeviceSnapshot> = snapshots
            .iter()
            .filter(|snap| snap.percent <= 100)
            .cloned()
            .collect();
        if *state.snapshots.borrow() != filtered {
            state.snapshots.replace(filtered);
            if state.settings.borrow().show_battery_in_taskbar {
                state.update_tray();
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
        host.state.register_tray();
        host
    }

    fn destroy_window(&self) {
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
}

impl State {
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
        (REQUEST_WAKE, Some(state)) => return state.accept_wake() as LRESULT,
        (SHOW_WINDOW, Some(state)) => {
            state.open(wparam == 0);
            return 0;
        }
        (HIDE_WINDOW, Some(state)) => {
            state.hide();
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
}
