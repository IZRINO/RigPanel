#[cfg(windows)]
mod instance;
#[cfg(windows)]
mod tray;

#[cfg(windows)]
pub(crate) use instance::PrimaryInstance;
#[cfg(windows)]
pub(crate) use tray::Lifecycle;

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
}
