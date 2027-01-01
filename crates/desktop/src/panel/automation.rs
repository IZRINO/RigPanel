//! Zero-polling bridge between `rigpanel_platform::AutomationHost` and the GPUI
//! desktop thread, plus background loading of `OnlineDeviceSurface` metadata.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use rigpanel_platform::{
    AutomationSnapshot, BindingPermissions, Dashboard, LogicalDeviceId, OnlineDeviceSurface,
    PhysicalDeviceKey, PlatformContext, load_plugin_input_surface_with,
};

struct WatchState {
    queue: VecDeque<AutomationSnapshot>,
    waker: Option<Waker>,
    closed: bool,
}

/// Zero-polling async queue carrying `AutomationSnapshot` updates from the
/// `AutomationHost` thread onto GPUI's foreground executor.
#[derive(Clone)]
pub(super) struct SnapshotWatch {
    inner: Arc<Mutex<WatchState>>,
}

impl SnapshotWatch {
    pub(super) fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(WatchState {
                queue: VecDeque::new(),
                waker: None,
                closed: false,
            })),
        }
    }

    pub(super) fn push(&self, snapshot: AutomationSnapshot) {
        let waker = if let Ok(mut guard) = self.inner.lock() {
            if guard.closed {
                return;
            }
            // Keep at most the latest 16 snapshots so fast transitions never grow unbounded.
            while guard.queue.len() >= 16 {
                guard.queue.pop_front();
            }
            guard.queue.push_back(snapshot);
            guard.waker.take()
        } else {
            None
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub(super) fn close(&self) {
        let waker = if let Ok(mut guard) = self.inner.lock() {
            guard.closed = true;
            guard.waker.take()
        } else {
            None
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub(super) async fn next(&self) -> Option<AutomationSnapshot> {
        poll_fn(|cx| {
            let Ok(mut guard) = self.inner.lock() else {
                return Poll::Ready(None);
            };
            if let Some(snapshot) = guard.queue.pop_front() {
                return Poll::Ready(Some(snapshot));
            }
            if guard.closed {
                return Poll::Ready(None);
            }
            guard.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

/// Load `[input_surface]` and `[onboard_macro]` metadata off the UI thread so
/// `BindingResolver` and `ExecutionPlanner` reflect real online devices.
pub(super) fn load_online_surfaces(
    ctx: &PlatformContext,
    dashboard: &Dashboard,
) -> Vec<OnlineDeviceSurface> {
    dashboard
        .devices
        .iter()
        .map(|row| {
            let logical_device = row
                .telemetry
                .logical_device
                .clone()
                .unwrap_or_else(|| LogicalDeviceId::new(row.plugin_id.clone()));
            let loaded = row
                .content_sha256
                .as_deref()
                .and_then(|sha| load_plugin_input_surface_with(ctx, &row.plugin_id, sha));
            let unique_online = row.connected && row.connected_count == 1;
            let verified =
                unique_online && row.content_sha256.is_some() && row.connection_epoch.is_some();
            OnlineDeviceSurface {
                logical_device,
                physical_key: PhysicalDeviceKey::new(row.vendor_id, row.product_id),
                category: row.category,
                connected: unique_online,
                verified,
                permissions: BindingPermissions {
                    read: row.direct_permissions.settings.read,
                    adjust: row.direct_permissions.settings.adjust,
                    onboard: row.direct_permissions.settings.onboard,
                },
                available_capabilities: row.declared_capabilities.iter().copied().collect(),
                input_surface: loaded.as_ref().map(|item| item.surface.clone()),
                onboard_macro: loaded.and_then(|item| item.onboard_macro),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::SnapshotWatch;
    use rigpanel_platform::{AutomationSnapshot, MacroReleaseReason};

    #[test]
    fn snapshot_watch_bounds_queue_and_wakes_on_close() {
        let watch = SnapshotWatch::new();
        for idx in 0..20 {
            watch.push(AutomationSnapshot {
                running: idx % 2 == 0,
                last_release_reason: Some(MacroReleaseReason::GlobalPause),
                ..AutomationSnapshot::default()
            });
        }
        let guard = watch.inner.lock().unwrap();
        assert_eq!(guard.queue.len(), 16);
        drop(guard);
        watch.close();
        assert!(watch.inner.lock().unwrap().closed);
    }
}
