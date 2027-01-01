//! Zero-polling bridge between `rigpanel_platform::AutomationHost` and the GPUI
//! desktop thread, background loading of `OnlineDeviceSurface` metadata, and
//! non-battery `on_report` push subscription reconciliation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use rigpanel_platform::{
    AutomationSnapshot, BindingPermissions, CapabilityError, ConnectionEpoch, Dashboard,
    DirectAuthorizationEpoch, HidTopologyEpoch, LogicalDeviceId, ModelRow, OnlineDeviceSurface,
    PhysicalDeviceKey, PlatformContext, load_plugin_input_surface_with, subscribe_reports_with,
    unsubscribe_reports_with,
};

use super::battery;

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

#[derive(Clone, Eq, PartialEq)]
struct SubscriptionBinding {
    content_sha256: Option<String>,
    connection_epoch: Option<ConnectionEpoch>,
    direct_authorization: Option<DirectAuthorizationEpoch>,
    hid_topology: Option<HidTopologyEpoch>,
}

impl SubscriptionBinding {
    fn from_row(row: &ModelRow) -> Self {
        Self {
            content_sha256: row.content_sha256.clone(),
            connection_epoch: row.connection_epoch.clone(),
            direct_authorization: row.direct_authorization,
            hid_topology: row.hid_topology.clone(),
        }
    }
}

/// Returns `true` when a device row can safely hold a non-battery `on_report`
/// subscription (`settings.read` + `direct_authorization` + `hid_topology` +
/// `connection_epoch`), WITHOUT requiring `background_battery`.
pub(super) fn non_battery_push_eligible(row: &ModelRow, recovery_required: bool) -> bool {
    !recovery_required
        && row.connected
        && row.connected_count == 1
        && !row.telemetry.push_report_aliases.is_empty()
        && row.content_sha256.is_some()
        && row.direct_permissions.settings.read
        && row.direct_authorization.is_some()
        && row.connection_epoch.is_some()
        && row
            .hid_topology
            .as_ref()
            .is_some_and(|topology| !topology.is_empty())
}

#[derive(Default)]
struct ReportSubscriptions {
    owned: BTreeMap<(String, String), (ModelRow, SubscriptionBinding)>,
}

impl ReportSubscriptions {
    fn reconcile_with(
        &mut self,
        dashboard: Option<&Dashboard>,
        blocked: &[bool],
        battery_active: bool,
        paused: bool,
        mut subscribe: impl FnMut(&ModelRow, &str) -> Result<(), CapabilityError>,
        mut unsubscribe: impl FnMut(&ModelRow, &str) -> Result<(), CapabilityError>,
    ) {
        let mut desired: BTreeMap<(String, String), (ModelRow, SubscriptionBinding)> =
            BTreeMap::new();
        let mut battery_owned: BTreeSet<(String, String)> = BTreeSet::new();

        if !paused && let Some(dashboard) = dashboard {
            for (idx, row) in dashboard.devices.iter().enumerate() {
                let recovery_required = blocked.get(idx).copied().unwrap_or(false);
                if battery_active && battery::push_subscribable_target(row, recovery_required) {
                    for alias in &row.telemetry.push_report_aliases {
                        battery_owned.insert((row.plugin_id.clone(), alias.clone()));
                    }
                    continue;
                }
                if !non_battery_push_eligible(row, recovery_required) {
                    continue;
                }
                let binding = SubscriptionBinding::from_row(row);
                for alias in &row.telemetry.push_report_aliases {
                    desired.insert(
                        (row.plugin_id.clone(), alias.clone()),
                        (row.clone(), binding.clone()),
                    );
                }
            }
        }

        // Remove stale, revoked, disconnected, or ownership-transferred aliases.
        let existing_keys: Vec<(String, String)> = self.owned.keys().cloned().collect();
        for key in existing_keys {
            if battery_owned.contains(&key) {
                // Ownership moved to battery.rs; drop tracking without unsubscribing.
                self.owned.remove(&key);
                continue;
            }
            let Some((old_row, old_binding)) = self.owned.get(&key) else {
                continue;
            };
            let keep = desired
                .get(&key)
                .is_some_and(|(_, next_binding)| next_binding == old_binding);
            if !keep {
                let old_row = old_row.clone();
                let _ = unsubscribe(&old_row, &key.1);
                self.owned.remove(&key);
            }
        }

        // Subscribe newly eligible (or rebound) non-battery aliases.
        for (key, (row, binding)) in desired {
            if self.owned.contains_key(&key) {
                continue;
            }
            if subscribe(&row, &key.1).is_ok() {
                self.owned.insert(key, (row, binding));
            }
        }
    }
}

/// Shared off-UI-thread tracker for non-battery `on_report` push subscriptions
/// owned by `automation` (distinct from `battery.rs` subscriptions).
#[derive(Clone, Default)]
pub(super) struct ReportSubscriptionState {
    inner: Arc<Mutex<ReportSubscriptions>>,
}

impl ReportSubscriptionState {
    pub(super) fn reconcile(
        &self,
        ctx: &PlatformContext,
        dashboard: Option<&Dashboard>,
        blocked: &[bool],
        battery_active: bool,
        paused: bool,
    ) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        state.reconcile_with(
            dashboard,
            blocked,
            battery_active,
            paused,
            |row, alias| subscribe_reports_with(ctx, row, alias),
            |row, alias| unsubscribe_reports_with(ctx, row, alias),
        );
    }

    pub(super) fn owned_keys(&self) -> BTreeSet<(String, String)> {
        self.inner
            .lock()
            .map(|state| state.owned.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub(super) fn has_owned_nonblocking(&self) -> bool {
        self.inner
            .try_lock()
            .is_ok_and(|state| !state.owned.is_empty())
    }

    pub(super) fn unsubscribe_all_in_background(&self, ctx: PlatformContext) {
        let state = self.clone();
        let _ = std::thread::Builder::new()
            .name("rigpanel-unsub".into())
            .spawn(move || {
                state.reconcile(&ctx, None, &[], false, true);
            });
    }
}

#[cfg(test)]
mod tests {
    use super::super::smoke::model;
    use super::{ReportSubscriptions, SnapshotWatch, non_battery_push_eligible};
    use rigpanel_platform::{
        AutomationSnapshot, ConnectionEpoch, Dashboard, DeviceCategory, DirectAuthorizationEpoch,
        HidTopologyEpoch, MacroReleaseReason, ModelRow, PowerSource,
    };

    fn make_vendor_row(
        plugin_id: &str,
        alias: &str,
        power_source: PowerSource,
        background_battery: bool,
    ) -> ModelRow {
        let mut row = model(
            plugin_id,
            &format!("{plugin_id} name"),
            DeviceCategory::Mouse,
            power_source,
            1,
            false,
        );
        row.content_sha256 = Some("a".repeat(64));
        row.hid_interface = Some(0);
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        row.connection_epoch = Some(ConnectionEpoch::fixture(1));
        row.telemetry.push_report_aliases = vec![alias.into()];
        row.direct_available.settings.read = true;
        row.direct_available.background_battery =
            power_source == PowerSource::Battery && background_battery;
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = background_battery;
        row
    }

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

    #[test]
    fn non_battery_on_report_subscribes_without_background_battery_and_skips_battery_owned() {
        let wired = make_vendor_row(
            "example.wired-pad",
            "vendor_in",
            PowerSource::WiredOnly,
            false,
        );
        let battery_row = make_vendor_row(
            "example.wireless-mouse",
            "batt_in",
            PowerSource::Battery,
            true,
        );

        assert!(non_battery_push_eligible(&wired, false));
        let mut missing_read = wired.clone();
        missing_read.direct_permissions.settings.read = false;
        assert!(!non_battery_push_eligible(&missing_read, false));
        let mut missing_auth = wired.clone();
        missing_auth.direct_authorization = None;
        assert!(!non_battery_push_eligible(&missing_auth, false));
        let mut missing_topology = wired.clone();
        missing_topology.hid_topology = None;
        assert!(!non_battery_push_eligible(&missing_topology, false));
        let mut missing_epoch = wired.clone();
        missing_epoch.connection_epoch = None;
        assert!(!non_battery_push_eligible(&missing_epoch, false));
        let mut multi_bound = wired.clone();
        multi_bound.connected_count = 2;
        assert!(!non_battery_push_eligible(&multi_bound, false));
        assert!(!non_battery_push_eligible(&wired, true));

        let dash = Dashboard {
            devices: vec![wired.clone(), battery_row.clone()],
            connected_models: Vec::new(),
        };
        let mut subs = ReportSubscriptions::default();
        let mut subscribed = Vec::new();
        let mut unsubscribed = Vec::new();
        subs.reconcile_with(
            Some(&dash),
            &[false, false],
            true,
            false,
            |row, alias| {
                subscribed.push((row.plugin_id.clone(), alias.to_owned()));
                Ok(())
            },
            |row, alias| {
                unsubscribed.push((row.plugin_id.clone(), alias.to_owned()));
                Ok(())
            },
        );
        assert_eq!(
            subscribed,
            vec![("example.wired-pad".to_owned(), "vendor_in".to_owned())]
        );
        assert!(unsubscribed.is_empty());

        // When battery watching stops, automation can manage battery_row aliases too.
        subscribed.clear();
        subs.reconcile_with(
            Some(&dash),
            &[false, false],
            false,
            false,
            |row, alias| {
                subscribed.push((row.plugin_id.clone(), alias.to_owned()));
                Ok(())
            },
            |row, alias| {
                unsubscribed.push((row.plugin_id.clone(), alias.to_owned()));
                Ok(())
            },
        );
        assert_eq!(
            subscribed,
            vec![("example.wireless-mouse".to_owned(), "batt_in".to_owned())]
        );
        assert!(unsubscribed.is_empty());

        // When battery watching becomes active again, ownership yields WITHOUT unsubscribing.
        subs.reconcile_with(
            Some(&dash),
            &[false, false],
            true,
            false,
            |_, _| Ok(()),
            |row, alias| {
                unsubscribed.push((row.plugin_id.clone(), alias.to_owned()));
                Ok(())
            },
        );
        assert!(unsubscribed.is_empty());

        // Disconnect / pause cleanly unsubscribes automation-owned aliases only.
        subs.reconcile_with(
            Some(&dash),
            &[false, false],
            true,
            true,
            |_, _| Ok(()),
            |row, alias| {
                unsubscribed.push((row.plugin_id.clone(), alias.to_owned()));
                Ok(())
            },
        );
        assert_eq!(
            unsubscribed,
            vec![("example.wired-pad".to_owned(), "vendor_in".to_owned())]
        );
        assert!(subs.owned.is_empty());

        // Revoke unsubscribes immediately.
        subs.reconcile_with(
            Some(&dash),
            &[false, false],
            true,
            false,
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        unsubscribed.clear();
        let mut revoked = wired;
        revoked.direct_permissions.settings.read = false;
        let revoked_dash = Dashboard {
            devices: vec![revoked, battery_row],
            connected_models: Vec::new(),
        };
        subs.reconcile_with(
            Some(&revoked_dash),
            &[false, false],
            true,
            false,
            |_, _| Ok(()),
            |row, alias| {
                unsubscribed.push((row.plugin_id.clone(), alias.to_owned()));
                Ok(())
            },
        );
        assert_eq!(
            unsubscribed,
            vec![("example.wired-pad".to_owned(), "vendor_in".to_owned())]
        );
    }
}
