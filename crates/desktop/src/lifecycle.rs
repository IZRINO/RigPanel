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

use std::sync::{Arc, Mutex, OnceLock};

use rigpanel_platform::MacroReleaseReason;

type ReleaseHook = Arc<dyn Fn(MacroReleaseReason) + Send + Sync + 'static>;

struct ReleaseHookRegistry {
    next_id: u64,
    hooks: Vec<(u64, ReleaseHook)>,
}

/// RAII guard returned by [`register_macro_release_hook`]; unregisters the hook
/// when dropped so short-lived views never leak callbacks.
pub(crate) struct ReleaseHookGuard {
    id: u64,
    active: bool,
}

impl Drop for ReleaseHookGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            unregister_macro_release_hook(self.id);
        }
    }
}

fn release_hooks() -> &'static Mutex<ReleaseHookRegistry> {
    static HOOKS: OnceLock<Mutex<ReleaseHookRegistry>> = OnceLock::new();
    HOOKS.get_or_init(|| {
        Mutex::new(ReleaseHookRegistry {
            next_id: 1,
            hooks: Vec::new(),
        })
    })
}

/// Register a shutdown/suspend/exit/pause callback that releases any held macro
/// inputs (`AutomationHost` / `IrRuntime`) so keys never stick.
pub(crate) fn register_macro_release_hook(
    hook: impl Fn(MacroReleaseReason) + Send + Sync + 'static,
) -> ReleaseHookGuard {
    let mut id = 0;
    if let Ok(mut reg) = release_hooks().lock() {
        id = reg.next_id;
        reg.next_id = reg.next_id.wrapping_add(1).max(1);
        reg.hooks.push((id, Arc::new(hook)));
    }
    ReleaseHookGuard {
        id,
        active: id != 0,
    }
}

fn unregister_macro_release_hook(id: u64) {
    if let Ok(mut reg) = release_hooks().lock() {
        reg.hooks.retain(|(hook_id, _)| *hook_id != id);
    }
}

/// Invoke all registered macro release hooks with a typed [`MacroReleaseReason`].
/// Clones hook handles under the lock and drops the mutex before invoking them
/// so callbacks may safely re-enter registration or release APIs without deadlock.
pub(crate) fn trigger_macro_release_all(reason: MacroReleaseReason) {
    let hooks: Vec<ReleaseHook> = match release_hooks().lock() {
        Ok(reg) => reg.hooks.iter().map(|(_, hook)| Arc::clone(hook)).collect(),
        Err(_) => return,
    };
    for hook in hooks {
        hook(reason);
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
        let _guard = register_macro_release_hook(move |reason| {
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

    #[test]
    fn release_hook_guard_unregisters_on_drop_and_allows_reentrant_calls() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_hook = Arc::clone(&calls);
        let guard = register_macro_release_hook(move |_| {
            calls_hook.fetch_add(1, Ordering::SeqCst);
        });
        trigger_macro_release_all(MacroReleaseReason::ManualRelease);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        drop(guard);
        trigger_macro_release_all(MacroReleaseReason::ManualRelease);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Re-entering register/unregister inside a release hook must not deadlock.
        let nested_calls = Arc::new(AtomicUsize::new(0));
        let nested_hook = Arc::clone(&nested_calls);
        let _reentrant = register_macro_release_hook(move |_| {
            nested_hook.fetch_add(1, Ordering::SeqCst);
            let inner = register_macro_release_hook(|_| {});
            drop(inner);
        });
        trigger_macro_release_all(MacroReleaseReason::GlobalPause);
        assert_eq!(nested_calls.load(Ordering::SeqCst), 1);
    }
}
