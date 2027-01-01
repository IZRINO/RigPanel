//! Zero-polling foreground window change and tracked process-exit observer.

use std::fmt;
use std::path::{Path, PathBuf};

/// Foreground window transition observed from the OS window manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForegroundEvent {
    pub process_id: u32,
    pub image_path: Option<PathBuf>,
    pub image_name: Option<String>,
}

/// Notification emitted by [`ForegroundObserver`] via OS window-focus hooks
/// and kernel process-wait handles (zero polling).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForegroundNotification {
    FocusChanged(ForegroundEvent),
    ProcessExited { process_id: u32 },
}

/// Error returned when starting the foreground observer.
#[derive(Debug)]
pub enum ForegroundError {
    UnsupportedPlatform,
    Windows { operation: &'static str, code: u32 },
}

impl fmt::Display for ForegroundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("foreground observer requires Windows"),
            Self::Windows { operation, code } => write!(f, "{operation}: Windows error {code}"),
        }
    }
}

impl std::error::Error for ForegroundError {}

/// Extract the executable file name from a full image path.
pub fn process_image_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// Event-driven foreground observer backed by `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`
/// and `RegisterWaitForSingleObject` on a dedicated message-loop thread with zero
/// timers or polling.
pub struct ForegroundObserver {
    #[cfg(windows)]
    inner: Option<crate::windows::ForegroundObserver>,
    #[cfg(not(windows))]
    _unsupported: std::convert::Infallible,
}

impl ForegroundObserver {
    pub fn start(
        on_change: impl Fn(ForegroundEvent) + Send + Sync + 'static,
    ) -> Result<Self, ForegroundError> {
        Self::start_notifications(move |notification| {
            if let ForegroundNotification::FocusChanged(event) = notification {
                on_change(event);
            }
        })
    }

    pub fn start_notifications(
        on_notification: impl Fn(ForegroundNotification) + Send + Sync + 'static,
    ) -> Result<Self, ForegroundError> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: Some(crate::windows::ForegroundObserver::start(on_notification)?),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = on_notification;
            Err(ForegroundError::UnsupportedPlatform)
        }
    }

    pub fn stop(&mut self) {
        #[cfg(windows)]
        if let Some(mut inner) = self.inner.take() {
            inner.stop();
        }
    }
}

impl Drop for ForegroundObserver {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_executable_basename() {
        assert_eq!(
            process_image_name(Path::new(r"C:\Program Files\Example\Game.exe")),
            Some("Game.exe".to_owned())
        );
        assert_eq!(process_image_name(Path::new("")), None);
    }
}
