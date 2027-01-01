#[cfg(windows)]
mod instance;
#[cfg(windows)]
mod os;
#[cfg(windows)]
mod tray;

#[cfg(windows)]
pub(crate) use instance::PrimaryInstance;
#[cfg(windows)]
pub(crate) use os::ensure_supported_windows;
#[cfg(windows)]
pub(crate) use tray::Lifecycle;
#[cfg(all(windows, test))]
pub(crate) use tray::TrayPresentation;

use std::sync::{Mutex, OnceLock};

use rigpanel_platform::MacroReleaseReason;

type ReleaseHook = Box<dyn Fn(MacroReleaseReason) + Send + Sync + 'static>;

fn release_hooks() -> &'static Mutex<Vec<ReleaseHook>> {
    static HOOKS: OnceLock<Mutex<Vec<ReleaseHook>>> = OnceLock::new();
    HOOKS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Register a shutdown/suspend/exit/pause callback that releases any held macro
/// inputs (`AutomationHost` / `IrRuntime`) so keys never stick.
pub(crate) fn register_macro_release_hook(
    hook: impl Fn(MacroReleaseReason) + Send + Sync + 'static,
) {
    if let Ok(mut hooks) = release_hooks().lock() {
        hooks.push(Box::new(hook));
    }
}

/// Invoke all registered macro release hooks with a typed [`MacroReleaseReason`].
/// Idempotent and safe to call from any exit path.
pub(crate) fn trigger_macro_release_all(reason: MacroReleaseReason) {
    if let Ok(guard) = release_hooks().lock() {
        for hook in guard.iter() {
            hook(reason);
        }
    }
}

fn starts_hidden(
    requested: bool,
    launch_on_startup: bool,
    start_minimized: bool,
    tray_available: bool,
) -> bool {
    requested && launch_on_startup && start_minimized && tray_available
}

fn hides_on_close(minimize_to_tray: bool, tray_available: bool) -> bool {
    minimize_to_tray && tray_available
}

fn hide_if_tray_reachable(
    verify_registration: impl FnOnce() -> bool,
    hide_window: impl FnOnce(),
) -> bool {
    if !verify_registration() {
        return false;
    }
    hide_window();
    true
}

fn acknowledge_wake(
    closing: bool,
    window_ready: bool,
    queue_restore: impl FnOnce() -> bool,
) -> bool {
    !closing && window_ready && queue_restore()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_silent_start_falls_back_to_a_window_when_the_tray_is_unavailable() {
        assert!(!starts_hidden(true, true, true, false));
        assert!(starts_hidden(true, true, true, true));
    }

    #[test]
    fn only_explicit_opted_in_startup_can_skip_the_window() {
        assert!(!starts_hidden(false, true, true, true));
        assert!(!starts_hidden(true, false, true, true));
        assert!(!starts_hidden(true, true, false, true));
    }

    #[test]
    fn closing_hides_only_with_a_working_tray_and_the_users_opt_in() {
        assert!(hides_on_close(true, true));
        assert!(!hides_on_close(true, false));
        assert!(!hides_on_close(false, true));
    }

    #[test]
    fn keeps_window_visible_if_shell_lost_registration_before_hiding() {
        let visible = std::cell::Cell::new(true);
        assert!(!hide_if_tray_reachable(|| false, || visible.set(false)));
        assert!(visible.get());
        assert!(hide_if_tray_reachable(|| true, || visible.set(false)));
        assert!(!visible.get());
    }

    #[test]
    fn wake_is_acknowledged_only_when_a_live_primary_can_restore_its_window() {
        assert!(!acknowledge_wake(true, true, || panic!("quitting")));
        assert!(!acknowledge_wake(false, false, || panic!("no window yet")));
        assert!(!acknowledge_wake(false, true, || false));
        assert!(acknowledge_wake(false, true, || true));
    }

    #[test]
    fn macro_release_hooks_fire_for_exit_suspend_shutdown_and_pause_reasons() {
        use std::sync::{Arc, Mutex};

        let recorded: Arc<Mutex<Vec<MacroReleaseReason>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&recorded);
        register_macro_release_hook(move |reason| {
            if let Ok(mut guard) = sink.lock() {
                guard.push(reason);
            }
        });
        for reason in [
            MacroReleaseReason::GlobalPause,
            MacroReleaseReason::PowerSuspend,
            MacroReleaseReason::WindowClose,
            MacroReleaseReason::Shutdown,
        ] {
            trigger_macro_release_all(reason);
        }
        let guard = recorded.lock().unwrap();
        assert_eq!(
            *guard,
            vec![
                MacroReleaseReason::GlobalPause,
                MacroReleaseReason::PowerSuspend,
                MacroReleaseReason::WindowClose,
                MacroReleaseReason::Shutdown,
            ]
        );
    }
}
