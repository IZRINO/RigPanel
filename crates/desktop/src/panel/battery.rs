use super::{Panel, TargetStateUnknown, Task};
use gpui_kit::Context;
use rigpanel_platform::{
    BatteryReading, ConnectionEpoch, Dashboard, DirectAuthorizationEpoch, HidTopologyEpoch,
    KernelEventKind, ModelRow, PlatformContext, read_device_battery_with,
};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    task::{Context as TaskContext, Poll},
    time::{Duration, Instant},
};

const POLL_INTERVAL: Duration = Duration::from_secs(5);
const READ_WINDOW: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Readout {
    pub(crate) device: String,
    pub(crate) percent: u8,
    pub(crate) charging: bool,
}

impl Readout {
    pub(crate) fn charging_label(&self) -> &'static str {
        if self.charging {
            "充电中"
        } else {
            "未充电"
        }
    }

    pub(crate) fn summary(&self) -> String {
        format!(
            "{} · {}% · {}",
            self.device,
            self.percent,
            self.charging_label()
        )
    }
}

#[derive(Clone, Eq, PartialEq)]
struct BatteryAuthorization {
    generation: DirectAuthorizationEpoch,
    topology: HidTopologyEpoch,
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Sample {
    pub(super) readout: Readout,
    plugin_id: String,
    fingerprint: Option<String>,
    epoch: ConnectionEpoch,
    authorization: BatteryAuthorization,
}

impl Sample {
    fn is_from(&self, id: &str, fingerprint: Option<&str>) -> bool {
        self.plugin_id == id && self.fingerprint.as_deref() == fingerprint
    }

    fn is_current(&self, row: &ModelRow) -> bool {
        self.is_from(&row.plugin_id, row.content_sha256.as_deref())
            && authorized_target(row)
                .is_some_and(|(epoch, auth)| epoch == self.epoch && auth == self.authorization)
    }
}

#[derive(Default, Eq, PartialEq)]
pub(super) enum Status {
    #[default]
    NoSupportedDevice,
    DiscoveryUnavailable,
    NeedsAuthorization,
    AwaitingReading,
    Available(Sample),
}

fn connected_battery(row: &ModelRow) -> bool {
    row.connected && row.supports_battery()
}

fn has_battery_consent(row: &ModelRow) -> bool {
    row.direct_battery_authorized()
}

fn authorized_target(row: &ModelRow) -> Option<(ConnectionEpoch, BatteryAuthorization)> {
    if !connected_battery(row) || row.connected_count != 1 || !row.direct_battery_authorized() {
        return None;
    }
    let epoch = row.connection_epoch.as_ref()?.clone();
    let topology = row
        .hid_topology
        .as_ref()
        .filter(|topology| !topology.is_empty())?
        .clone();
    Some((
        epoch,
        BatteryAuthorization {
            generation: row.direct_authorization?,
            topology,
        },
    ))
}

fn pollable_target(
    row: &ModelRow,
    recovery_required: bool,
) -> Option<(ConnectionEpoch, BatteryAuthorization)> {
    (!recovery_required)
        .then(|| authorized_target(row))
        .flatten()
}

fn idle_status(dashboard: &Dashboard) -> Status {
    let mut saw_connected = false;
    let mut saw_authorized = false;
    let mut saw_needs_consent = false;
    for row in &dashboard.devices {
        if !connected_battery(row) {
            continue;
        }
        saw_connected = true;
        if authorized_target(row).is_some() {
            saw_authorized = true;
        } else if !has_battery_consent(row) {
            saw_needs_consent = true;
        }
    }
    if saw_authorized {
        Status::AwaitingReading
    } else if saw_needs_consent {
        Status::NeedsAuthorization
    } else if saw_connected {
        Status::AwaitingReading
    } else {
        Status::NoSupportedDevice
    }
}

impl Status {
    #[cfg(test)]
    pub(super) fn observe(
        dashboard: &Dashboard,
        read: impl FnMut(&ModelRow) -> Option<BatteryReading>,
    ) -> Self {
        Self::observe_filtered(dashboard, |_| false, read)
    }

    fn observe_filtered_table(
        dashboard: &Dashboard,
        mut recovery_required: impl FnMut(&ModelRow) -> bool,
        mut read: impl FnMut(&ModelRow) -> Option<BatteryReading>,
    ) -> (BTreeMap<String, Sample>, Self) {
        let mut samples = BTreeMap::new();
        for row in &dashboard.devices {
            if let Some((epoch, authorization)) = pollable_target(row, recovery_required(row))
                && let Some(reading) = read(row)
            {
                samples.insert(
                    row.plugin_id.clone(),
                    Sample {
                        readout: Readout {
                            device: row.name.clone(),
                            percent: reading.percent(),
                            charging: reading.charging(),
                        },
                        plugin_id: row.plugin_id.clone(),
                        fingerprint: row.content_sha256.clone(),
                        epoch,
                        authorization,
                    },
                );
            }
        }
        let status = samples
            .values()
            .next()
            .cloned()
            .map_or_else(|| idle_status(dashboard), Self::Available);
        (samples, status)
    }

    #[cfg(test)]
    fn observe_filtered(
        dashboard: &Dashboard,
        recovery_required: impl FnMut(&ModelRow) -> bool,
        read: impl FnMut(&ModelRow) -> Option<BatteryReading>,
    ) -> Self {
        Self::observe_filtered_table(dashboard, recovery_required, read).1
    }

    fn readout(&self) -> Option<&Readout> {
        match self {
            Self::Available(sample) => Some(&sample.readout),
            _ => None,
        }
    }
}

/// Multi-device battery snapshot table keyed by `plugin_id`, retaining only
/// readings whose authorization, connection epoch, and HID topology still match.
#[derive(Default)]
pub(super) struct Monitor {
    samples: BTreeMap<String, Sample>,
    status: Status,
    revision: u64,
    task: Option<Task<()>>,
}

impl Monitor {
    fn advance_revision(&mut self) {
        // Work started before a newer dashboard or permission event cannot publish.
        self.revision = self.revision.wrapping_add(1);
    }

    fn replace_status(&mut self, status: Status) -> bool {
        let changed = self.status != status;
        match &status {
            Status::Available(sample) => {
                self.samples.clear();
                self.samples
                    .insert(sample.plugin_id.clone(), sample.clone());
            }
            _ => {
                self.samples.clear();
            }
        }
        self.status = status;
        changed
    }

    fn replace_table(&mut self, samples: BTreeMap<String, Sample>, status: Status) -> bool {
        let changed = self.samples != samples || self.status != status;
        self.samples = samples;
        self.status = status;
        changed
    }

    fn sync_status_from_samples(&mut self, dashboard: &Dashboard) -> bool {
        let next = self
            .samples
            .values()
            .next()
            .cloned()
            .map_or_else(|| idle_status(dashboard), Status::Available);
        if self.status == next {
            return false;
        }
        self.status = next;
        true
    }

    #[cfg(test)]
    fn reconcile(&mut self, dashboard: Option<&Dashboard>) -> bool {
        self.reconcile_filtered(dashboard, |_| false)
    }

    fn reconcile_filtered(
        &mut self,
        dashboard: Option<&Dashboard>,
        mut recovery_required: impl FnMut(&ModelRow) -> bool,
    ) -> bool {
        let Some(dashboard) = dashboard else {
            return self.replace_status(Status::DiscoveryUnavailable);
        };
        let before_len = self.samples.len();
        self.samples.retain(|_, sample| {
            dashboard
                .devices
                .iter()
                .any(|row| !recovery_required(row) && sample.is_current(row))
        });
        let removed = self.samples.len() != before_len;
        self.sync_status_from_samples(dashboard) || removed
    }

    #[cfg(test)]
    fn dashboard_changed(&mut self, dashboard: Option<&Dashboard>) -> bool {
        self.dashboard_changed_filtered(dashboard, |_| false)
    }

    fn dashboard_changed_filtered(
        &mut self,
        dashboard: Option<&Dashboard>,
        recovery_required: impl FnMut(&ModelRow) -> bool,
    ) -> bool {
        self.advance_revision();
        self.reconcile_filtered(dashboard, recovery_required)
    }

    fn direct_permission_changed(
        &mut self,
        id: &str,
        fingerprint: Option<&str>,
        current: Option<&ModelRow>,
        recovery_required: bool,
    ) -> bool {
        self.advance_revision();
        let removed = self.samples.get(id).is_some_and(|sample| {
            !sample.is_from(id, fingerprint)
                || current.is_none_or(|row| recovery_required || !sample.is_current(row))
        });
        if removed {
            self.samples.remove(id);
        }
        if let Some(primary) = self.samples.values().next().cloned() {
            let next = Status::Available(primary);
            let changed = self.status != next;
            self.status = next;
            return removed || changed;
        }
        if !removed {
            if let Some(row) = current
                && connected_battery(row)
            {
                let next = if pollable_target(row, recovery_required).is_none()
                    && !has_battery_consent(row)
                {
                    Status::NeedsAuthorization
                } else {
                    Status::AwaitingReading
                };
                return self.replace_status(next);
            }
            return false;
        }
        if let Some(row) = current {
            let next = if !connected_battery(row) {
                Status::NoSupportedDevice
            } else if pollable_target(row, recovery_required).is_none() && !has_battery_consent(row)
            {
                Status::NeedsAuthorization
            } else {
                Status::AwaitingReading
            };
            return self.replace_status(next);
        }
        self.replace_status(Status::AwaitingReading)
    }

    fn catalog_changed(&mut self) -> bool {
        self.advance_revision();
        if !self.samples.is_empty() || matches!(self.status, Status::Available(_)) {
            return self.replace_status(Status::AwaitingReading);
        }
        false
    }

    fn target_unknown(
        &mut self,
        dashboard: Option<&Dashboard>,
        target: &TargetStateUnknown,
    ) -> bool {
        self.advance_revision();
        let Some(dashboard) = dashboard else {
            return false;
        };
        let before_len = self.samples.len();
        self.samples.retain(|_, sample| {
            !dashboard.devices.iter().any(|row| {
                target.affects(row) && sample.is_from(&row.plugin_id, row.content_sha256.as_deref())
            })
        });
        if self.samples.len() == before_len {
            return false;
        }
        let next = self
            .samples
            .values()
            .next()
            .cloned()
            .map_or(Status::AwaitingReading, Status::Available);
        self.status = next;
        true
    }

    fn readout_for(&self, row: &ModelRow) -> Option<&Readout> {
        self.samples
            .get(&row.plugin_id)
            .filter(|sample| sample.is_current(row))
            .map(|sample| &sample.readout)
    }

    #[cfg(test)]
    pub(super) fn snapshot_count(&self) -> usize {
        self.samples.len()
    }

    #[cfg(test)]
    fn finish_poll(&mut self, revision: u64, status: Status) -> bool {
        self.revision == revision && self.replace_status(status)
    }

    fn finish_poll_table(
        &mut self,
        revision: u64,
        samples: BTreeMap<String, Sample>,
        status: Status,
    ) -> bool {
        self.revision == revision && self.replace_table(samples, status)
    }
}

fn poll_filtered_table(
    ctx: &PlatformContext,
    dashboard: &Dashboard,
    blocked: &[bool],
) -> (BTreeMap<String, Sample>, Status) {
    let deadline = Instant::now() + READ_WINDOW;
    let mut index = 0;
    Status::observe_filtered_table(
        dashboard,
        |_| {
            let recovery_required = blocked.get(index).copied().unwrap_or(false);
            index += 1;
            recovery_required
        },
        |row| {
            if Instant::now() >= deadline {
                return None;
            }
            read_device_battery_with(ctx, row).ok()
        },
    )
}

enum Either<A, B> {
    Left(A),
    Right(B),
}

struct Race<A, B> {
    left: Pin<Box<A>>,
    right: Pin<Box<B>>,
}

impl<A, B> Future for Race<A, B>
where
    A: Future,
    B: Future,
{
    type Output = Either<A::Output, B::Output>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        if let Poll::Ready(left) = self.left.as_mut().poll(cx) {
            return Poll::Ready(Either::Left(left));
        }
        if let Poll::Ready(right) = self.right.as_mut().poll(cx) {
            return Poll::Ready(Either::Right(right));
        }
        Poll::Pending
    }
}

impl Panel {
    pub(super) fn battery_status(&self) -> &Status {
        &self.battery.status
    }

    pub(super) fn battery_readout_for(&self, row: &ModelRow) -> Option<&Readout> {
        (self.app_settings().show_battery_in_taskbar && !self.read_recovery.required(row))
            .then(|| self.battery.readout_for(row))
            .flatten()
    }

    pub(super) fn battery_visible_on_home(&self) -> bool {
        self.dashboard.as_ref().is_some_and(|dashboard| {
            dashboard
                .devices
                .iter()
                .any(|row| self.battery_readout_for(row).is_some())
        })
    }

    fn publish_battery(&self, cx: &mut Context<Self>) {
        self.set_tray_battery(self.battery.status.readout());
        cx.notify();
    }

    pub(super) fn battery_dashboard_changed(
        &mut self,
        dashboard: Option<&Dashboard>,
        cx: &mut Context<Self>,
    ) {
        if !self.app_settings().show_battery_in_taskbar {
            return;
        }
        let changed = self
            .battery
            .dashboard_changed_filtered(dashboard, |row| self.read_recovery.required(row));
        #[cfg(test)]
        let changed = if self.synthetic {
            self.observe_synthetic_status(dashboard) | changed
        } else {
            changed
        };
        if changed {
            self.publish_battery(cx);
        }
    }

    pub(super) fn battery_direct_permission_changed(
        &mut self,
        id: &str,
        fingerprint: Option<&str>,
        current: Option<&ModelRow>,
        cx: &mut Context<Self>,
    ) {
        let recovery_required = current.is_some_and(|row| self.read_recovery.required(row));
        if self.app_settings().show_battery_in_taskbar
            && self
                .battery
                .direct_permission_changed(id, fingerprint, current, recovery_required)
        {
            self.publish_battery(cx);
        }
    }

    pub(super) fn battery_catalog_changed(&mut self, cx: &mut Context<Self>) {
        if self.app_settings().show_battery_in_taskbar && self.battery.catalog_changed() {
            self.publish_battery(cx);
        }
    }

    pub(super) fn battery_target_unknown(
        &mut self,
        target: &TargetStateUnknown,
        cx: &mut Context<Self>,
    ) {
        if self.app_settings().show_battery_in_taskbar
            && self.battery.target_unknown(self.dashboard.as_ref(), target)
        {
            self.publish_battery(cx);
        }
    }

    #[cfg(test)]
    fn observe_synthetic_status(&mut self, dashboard: Option<&Dashboard>) -> bool {
        let (samples, status) = dashboard.map_or_else(
            || (BTreeMap::new(), Status::default()),
            |dashboard| {
                Status::observe_filtered_table(
                    dashboard,
                    |row| self.read_recovery.required(row),
                    |row| {
                        super::smoke::battery_reading(row).or_else(|| {
                            let reading = self.telemetry.get(&row.plugin_id)?.battery?;
                            BatteryReading::new(reading.percent, reading.charging).ok()
                        })
                    },
                )
            },
        );
        self.battery.replace_table(samples, status)
    }

    pub(super) fn sync_tray_battery(&mut self, cx: &mut Context<Self>) {
        if !self.app_settings().show_battery_in_taskbar {
            self.battery.task = None;
            self.battery.advance_revision();
            if self.battery.replace_status(Status::NoSupportedDevice) {
                self.publish_battery(cx);
            }
            return;
        }
        #[cfg(test)]
        if self.synthetic {
            let dashboard = self.dashboard.take();
            let changed = self.observe_synthetic_status(dashboard.as_ref());
            self.dashboard = dashboard;
            if changed {
                self.publish_battery(cx);
            }
            return;
        }
        if self.battery.task.is_none() {
            if self.dashboard.is_some()
                && self
                    .battery
                    .reconcile_filtered(self.dashboard.as_ref(), |row| {
                        self.read_recovery.required(row)
                    })
            {
                self.publish_battery(cx);
            }
            let Some(platform_ctx) = self.platform_ctx.clone() else {
                return;
            };
            let subscription = platform_ctx.event_bus().ok().map(|bus| bus.subscribe());
            let executor = cx.background_executor().clone();
            self.battery.task = Some(cx.spawn(async move |view, cx| {
                loop {
                    let Ok(revision) = view.update(cx, |view, _| view.battery.revision) else {
                        break;
                    };
                    let ctx = platform_ctx.clone();
                    let dashboard = executor
                        .spawn(async move { rigpanel_platform::refresh_with(&ctx).ok() })
                        .await;
                    let Ok(plan) = view.update(cx, |view, cx| {
                        if view.battery.revision != revision {
                            return None;
                        }
                        if view.battery.reconcile_filtered(dashboard.as_ref(), |row| {
                            view.read_recovery.required(row)
                        }) {
                            view.publish_battery(cx);
                        }
                        let blocked = dashboard.as_ref().map(|dashboard| {
                            dashboard
                                .devices
                                .iter()
                                .map(|row| view.read_recovery.required(row))
                                .collect::<Vec<_>>()
                        });
                        Some((dashboard, blocked))
                    }) else {
                        break;
                    };
                    let Some((dashboard, blocked)) = plan else {
                        continue;
                    };
                    let has_eligible_target = dashboard.as_ref().zip(blocked.as_ref()).is_some_and(
                        |(dashboard, blocked)| {
                            dashboard.devices.iter().zip(blocked).any(
                                |(row, &recovery_required)| {
                                    pollable_target(row, recovery_required).is_some()
                                },
                            )
                        },
                    );
                    if has_eligible_target
                        && let (Some(dashboard), Some(blocked)) = (dashboard, blocked)
                    {
                        let ctx = platform_ctx.clone();
                        let (samples, status) = executor
                            .spawn(async move { poll_filtered_table(&ctx, &dashboard, &blocked) })
                            .await;
                        let Ok(current) = view.update(cx, |view, cx| {
                            if view.battery.finish_poll_table(revision, samples, status) {
                                view.publish_battery(cx);
                            }
                            view.battery.revision == revision
                        }) else {
                            break;
                        };
                        if !current {
                            continue;
                        }
                    }

                    // Only keep a low-frequency fallback timer when an eligible
                    // authorized wireless device is active without push events;
                    // otherwise wait purely on the OS kernel event bus.
                    match (has_eligible_target, subscription.as_ref()) {
                        (true, Some(sub)) => {
                            let raced = Race {
                                left: Box::pin(sub.next_event()),
                                right: Box::pin(executor.timer(POLL_INTERVAL)),
                            }
                            .await;
                            match raced {
                                Either::Left(Some(event)) => {
                                    if is_plugins_invalidation(event.kind) {
                                        platform_ctx.invalidate_plugin_cache();
                                    }
                                }
                                Either::Left(None) => break,
                                Either::Right(()) => {}
                            }
                        }
                        (false, Some(sub)) => {
                            let Some(event) = sub.next_event().await else {
                                break;
                            };
                            if is_plugins_invalidation(event.kind) {
                                platform_ctx.invalidate_plugin_cache();
                            }
                        }
                        (true, None) => {
                            executor.timer(POLL_INTERVAL).await;
                        }
                        (false, None) => {
                            break;
                        }
                    }
                }
            }));
        }
    }
}

fn is_plugins_invalidation(kind: KernelEventKind) -> bool {
    matches!(
        kind,
        KernelEventKind::PluginsDirectory
            | KernelEventKind::DirectoryOverflow { plugins: true }
            | KernelEventKind::DirectoryError { plugins: true }
            | KernelEventKind::DirectoryParentReplaced { plugins: true }
    )
}

#[cfg(test)]
mod tests {
    use super::super::smoke::model;
    use super::*;
    use rigpanel_platform::{DeviceCategory, PowerSource};

    #[test]
    fn displays_only_a_current_authorized_battery_sample() {
        let mut wired = direct_battery_row();
        wired.plugin_id = "fixture.wired".into();
        wired.name = "Wired".into();
        wired.power_source = PowerSource::WiredOnly;
        wired.direct_permissions.settings.read = true;
        wired.direct_permissions.background_battery = true;
        wired.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut wireless = direct_battery_row();
        wireless.plugin_id = "fixture.wireless".into();
        wireless.name = "Wireless".into();
        wireless.direct_permissions.settings.read = true;
        wireless.direct_permissions.background_battery = true;
        wireless.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![wired, wireless],
        };
        for (percent, charging) in [(74, false), (18, false), (24, true)] {
            let observed = Status::observe(&dashboard, |row| {
                assert_eq!(row.plugin_id, "fixture.wireless");
                BatteryReading::new(percent, charging).ok()
            });
            assert_eq!(
                observed.readout(),
                Some(&Readout {
                    device: "Wireless".into(),
                    percent,
                    charging
                })
            );
        }
        assert!(matches!(
            Status::observe(&dashboard, |_| BatteryReading::new(101, false).ok()),
            Status::AwaitingReading
        ));
        dashboard.devices[1].connected_count = 2;
        let no_read =
            |_: &ModelRow| panic!("no access to ambiguous, unconfirmed or revoked devices");
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::AwaitingReading
        ));
        dashboard.devices[1].connected_count = 1;
        let epoch = dashboard.devices[1].connection_epoch.take();
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::AwaitingReading
        ));
        dashboard.devices[1].connection_epoch = epoch;
        dashboard.devices[1].direct_permissions.settings.read = false;
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::NeedsAuthorization
        ));
        dashboard.devices[1].connected = false;
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::NoSupportedDevice
        ));
    }

    fn battery_dashboard() -> Dashboard {
        let mut row = direct_battery_row();
        row.plugin_id = "fixture.wireless".into();
        row.name = "Wireless".into();
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        Dashboard {
            connected_models: Vec::new(),
            devices: vec![row],
        }
    }

    fn sample(dashboard: &Dashboard) -> Status {
        Status::observe(dashboard, |_| BatteryReading::new(74, false).ok())
    }

    #[test]
    fn dashboard_changes_clear_the_sample_and_discard_an_older_poll() {
        let changes: [fn(&mut ModelRow); 6] = [
            |row| row.direct_permissions.settings.read = false,
            |row| row.direct_permissions.background_battery = false,
            |row| row.connected = false,
            |row| row.connection_epoch = None,
            |row| row.connected_count = 2,
            |row| row.content_sha256 = Some("b".repeat(64)),
        ];
        for change in changes {
            let mut dashboard = battery_dashboard();
            let mut monitor = Monitor::default();
            assert!(monitor.finish_poll(monitor.revision, sample(&dashboard)));
            assert!(!monitor.dashboard_changed(Some(&dashboard)));
            assert!(monitor.status.readout().is_some());
            let revision = monitor.revision;
            let outdated = sample(&dashboard);

            change(&mut dashboard.devices[0]);
            assert!(monitor.dashboard_changed(Some(&dashboard)));
            assert!(monitor.status.readout().is_none());
            assert!(!monitor.finish_poll(revision, outdated));
            assert!(monitor.status.readout().is_none());
        }
    }

    #[test]
    fn a_poll_clears_the_previous_device_before_reading_another() {
        let mut dashboard = battery_dashboard();
        let mut monitor = Monitor::default();
        assert!(monitor.finish_poll(monitor.revision, sample(&dashboard)));

        dashboard.devices[0].plugin_id = "fixture.another".into();
        assert!(monitor.reconcile(Some(&dashboard)));
        assert!(matches!(monitor.status, Status::AwaitingReading));
    }

    #[test]
    fn failed_discovery_clears_the_sample_without_claiming_a_connection() {
        let dashboard = battery_dashboard();
        let mut monitor = Monitor::default();
        assert!(monitor.finish_poll(monitor.revision, sample(&dashboard)));
        let revision = monitor.revision;

        assert!(monitor.dashboard_changed(None));
        assert!(matches!(monitor.status, Status::DiscoveryUnavailable));
        assert!(!monitor.finish_poll(revision, sample(&dashboard)));
    }

    fn direct_battery_row() -> ModelRow {
        let mut row = model(
            "example.direct-battery",
            "Direct Battery Mouse",
            DeviceCategory::Mouse,
            PowerSource::Battery,
            1,
            false,
        );
        row.content_sha256 = Some("a".repeat(64));
        row.hid_interface = Some(0);
        row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        row.direct_available.settings.read = true;
        row.direct_available.background_battery = true;
        row
    }

    #[test]
    fn direct_battery_requires_per_package_consent_and_shares_confirmed_readout() {
        let mut dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![direct_battery_row()],
        };
        let no_read =
            |_: &ModelRow| panic!("background battery must not read without full consent");

        // Global switch on, no grants yet -> no read, normal tray icon.
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::NeedsAuthorization
        ));

        // DirectHid/read only, without per-package background battery consent -> no read.
        dashboard.devices[0].direct_permissions.settings.read = true;
        dashboard.devices[0].direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::NeedsAuthorization
        ));

        // Per-package background battery without read -> still no read.
        dashboard.devices[0].direct_permissions.settings.read = false;
        dashboard.devices[0].direct_permissions.background_battery = true;
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::NeedsAuthorization
        ));

        // Read + per-package background battery + unique epoch -> reads and shares readout.
        dashboard.devices[0].direct_permissions.settings.read = true;
        let mut monitor = Monitor::default();
        let observed = Status::observe(&dashboard, |row| {
            assert_eq!(row.plugin_id, "example.direct-battery");
            BatteryReading::new(82, true).ok()
        });
        assert!(monitor.finish_poll(monitor.revision, observed));
        let expected = Readout {
            device: "Direct Battery Mouse".into(),
            percent: 82,
            charging: true,
        };
        assert_eq!(monitor.status.readout(), Some(&expected));
        assert_eq!(monitor.readout_for(&dashboard.devices[0]), Some(&expected));

        // Subsequent poll failure or invalid reading clears both tray and desktop readout.
        let failed = Status::observe(&dashboard, |_| None);
        assert!(monitor.finish_poll(monitor.revision, failed));
        assert!(matches!(monitor.status, Status::AwaitingReading));
        assert!(monitor.status.readout().is_none());
        assert!(monitor.readout_for(&dashboard.devices[0]).is_none());

        // Re-establish confirmed readout, then invalid percent (> 100) also clears both.
        let observed = Status::observe(&dashboard, |_| BatteryReading::new(50, false).ok());
        assert!(monitor.finish_poll(monitor.revision, observed));
        assert!(monitor.readout_for(&dashboard.devices[0]).is_some());
        let invalid = Status::observe(&dashboard, |_| BatteryReading::new(101, false).ok());
        assert!(monitor.finish_poll(monitor.revision, invalid));
        assert!(monitor.status.readout().is_none());
        assert!(monitor.readout_for(&dashboard.devices[0]).is_none());
    }

    #[test]
    fn direct_battery_clears_and_discards_late_polls_on_revocation_regrant_replace_or_binding_loss()
    {
        let changes: [fn(&mut ModelRow); 8] = [
            |row| row.direct_permissions.background_battery = false,
            |row| row.direct_permissions.settings.read = false,
            |row| row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2)),
            |row| row.content_sha256 = Some("b".repeat(64)),
            |row| row.connected = false,
            |row| row.connected_count = 2,
            |row| row.connection_epoch = Some(ConnectionEpoch::fixture(2)),
            |row| row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 2, 0, 0])),
        ];
        for change in changes {
            let mut row = direct_battery_row();
            row.direct_permissions.settings.read = true;
            row.direct_permissions.background_battery = true;
            row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
            let mut dashboard = Dashboard {
                connected_models: Vec::new(),
                devices: vec![row],
            };
            let mut monitor = Monitor::default();
            let initial = Status::observe(&dashboard, |_| BatteryReading::new(66, false).ok());
            assert!(monitor.finish_poll(monitor.revision, initial));
            assert!(monitor.readout_for(&dashboard.devices[0]).is_some());

            let stale_revision = monitor.revision;
            let late_result = Status::observe(&dashboard, |_| BatteryReading::new(65, false).ok());

            change(&mut dashboard.devices[0]);
            assert!(monitor.dashboard_changed(Some(&dashboard)));
            assert!(monitor.status.readout().is_none());
            assert!(monitor.readout_for(&dashboard.devices[0]).is_none());
            assert!(!monitor.finish_poll(stale_revision, late_result));
            assert!(monitor.status.readout().is_none());
        }

        // Turning off the global toggle clears active readout and discards late poll results.
        let mut row = direct_battery_row();
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row],
        };
        let mut monitor = Monitor::default();
        let initial = Status::observe(&dashboard, |_| BatteryReading::new(66, false).ok());
        assert!(monitor.finish_poll(monitor.revision, initial));
        let stale_revision = monitor.revision;
        let late_result = Status::observe(&dashboard, |_| BatteryReading::new(64, false).ok());

        monitor.advance_revision();
        assert!(monitor.replace_status(Status::NoSupportedDevice));
        assert!(monitor.status.readout().is_none());
        assert!(monitor.readout_for(&dashboard.devices[0]).is_none());
        assert!(!monitor.finish_poll(stale_revision, late_result));
        assert!(monitor.status.readout().is_none());
    }

    #[test]
    fn non_battery_or_wired_direct_packages_keep_the_normal_tray_icon() {
        let mut wired = direct_battery_row();
        wired.power_source = PowerSource::WiredOnly;
        wired.direct_permissions.settings.read = true;
        wired.direct_permissions.background_battery = true;
        wired.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut no_battery_cap = direct_battery_row();
        no_battery_cap.plugin_id = "example.no-battery".into();
        no_battery_cap.direct_available.background_battery = false;
        no_battery_cap.direct_permissions.settings.read = true;
        no_battery_cap.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![wired, no_battery_cap],
        };
        let observed = Status::observe(&dashboard, |_| {
            panic!("wired or non-battery packages must never be polled for battery")
        });
        assert!(matches!(observed, Status::NoSupportedDevice));
        assert!(observed.readout().is_none());
    }

    #[test]
    fn direct_permission_change_clears_active_sample_and_discards_late_poll() {
        let mut base = direct_battery_row();
        base.direct_permissions.settings.read = true;
        base.direct_permissions.background_battery = true;
        base.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![base.clone()],
        };

        // 1. Keeping read=true while revoking only background_battery immediately clears readout.
        let mut revoked_battery = base.clone();
        revoked_battery.direct_permissions.background_battery = false;
        revoked_battery.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));

        // 2. Revoking read altogether clears readout.
        let mut revoked_read = base.clone();
        revoked_read.direct_permissions.settings.read = false;
        revoked_read.direct_permissions.background_battery = false;
        revoked_read.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));

        // 3. Re-granting / advancing grant_generation invalidates the old-generation sample.
        let mut regranted = base.clone();
        regranted.direct_authorization = Some(DirectAuthorizationEpoch::fixture(3));

        for (updated, expected_needs_auth) in [
            (Some(&revoked_battery), true),
            (Some(&revoked_read), true),
            (Some(&regranted), false),
            (None, false),
        ] {
            let mut monitor = Monitor::default();
            let confirmed = Status::observe(&dashboard, |_| BatteryReading::new(71, false).ok());
            assert!(monitor.finish_poll(monitor.revision, confirmed));
            assert!(monitor.status.readout().is_some());

            let stale_revision = monitor.revision;
            let late_poll = Status::observe(&dashboard, |_| BatteryReading::new(70, false).ok());

            assert!(monitor.direct_permission_changed(
                &base.plugin_id,
                base.content_sha256.as_deref(),
                updated,
                false,
            ));
            assert!(monitor.status.readout().is_none());
            assert!(monitor.readout_for(&base).is_none());
            if expected_needs_auth {
                assert!(matches!(monitor.status, Status::NeedsAuthorization));
            } else {
                assert!(matches!(monitor.status, Status::AwaitingReading));
            }
            assert!(!monitor.finish_poll(stale_revision, late_poll));
            assert!(monitor.status.readout().is_none());
        }
    }

    #[test]
    fn read_recovery_blocks_background_polling_and_clears_cached_battery() {
        let mut row = direct_battery_row();
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row.clone()],
        };

        let mut monitor = Monitor::default();
        let initial = Status::observe(&dashboard, |_| BatteryReading::new(68, true).ok());
        assert!(monitor.finish_poll(monitor.revision, initial));
        assert!(monitor.status.readout().is_some());

        // When read_recovery is required, reconcile clears the cached reading and polling skips it.
        assert!(monitor.reconcile_filtered(Some(&dashboard), |_| true));
        assert!(monitor.status.readout().is_none());
        assert!(pollable_target(&row, true).is_none());
        let observed = Status::observe_filtered(
            &dashboard,
            |_| true,
            |_| panic!("background polling must not run while read recovery is required"),
        );
        assert!(matches!(observed, Status::AwaitingReading));
        assert!(observed.readout().is_none());
    }

    #[test]
    fn missing_or_empty_hid_topology_blocks_direct_battery_polling() {
        let mut row = direct_battery_row();
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row.clone()],
        };
        let mut monitor = Monitor::default();
        let initial = Status::observe(&dashboard, |_| BatteryReading::new(77, false).ok());
        assert!(monitor.finish_poll(monitor.revision, initial));

        let mut missing_row = row;
        missing_row.hid_topology = None;
        let missing = Dashboard {
            connected_models: Vec::new(),
            devices: vec![missing_row],
        };
        assert!(monitor.dashboard_changed(Some(&missing)));
        assert!(monitor.status.readout().is_none());
        assert!(authorized_target(&missing.devices[0]).is_none());
        let observed = Status::observe(&missing, |_| {
            panic!("direct battery must not poll when hid_topology is missing")
        });
        assert!(matches!(observed, Status::AwaitingReading));
    }

    #[test]
    fn catalog_change_immediately_clears_active_readout_and_discards_late_poll() {
        let mut row = direct_battery_row();
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row],
        };
        let mut monitor = Monitor::default();
        let initial = Status::observe(&dashboard, |_| BatteryReading::new(55, false).ok());
        assert!(monitor.finish_poll(monitor.revision, initial));
        let stale_revision = monitor.revision;
        let late_poll = Status::observe(&dashboard, |_| BatteryReading::new(54, false).ok());

        assert!(monitor.catalog_changed());
        assert!(matches!(monitor.status, Status::AwaitingReading));
        assert!(monitor.status.readout().is_none());
        assert!(!monitor.finish_poll(stale_revision, late_poll));
        assert!(monitor.status.readout().is_none());
    }

    #[test]
    fn battery_package_requires_direct_consent_and_authorization() {
        let mut row = direct_battery_row();
        row.direct_permissions = Default::default();
        row.direct_authorization = None;

        assert!(!has_battery_consent(&row));
        assert!(authorized_target(&row).is_none());
    }

    #[test]
    fn direct_permission_grant_from_needs_authorization_moves_to_awaiting_reading() {
        let mut row = direct_battery_row();
        let mut monitor = Monitor::default();
        assert!(monitor.replace_status(Status::NeedsAuthorization));

        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        assert!(monitor.direct_permission_changed(
            &row.plugin_id,
            row.content_sha256.as_deref(),
            Some(&row),
            false,
        ));
        assert!(matches!(monitor.status, Status::AwaitingReading));
        assert!(monitor.status.readout().is_none());
    }

    #[test]
    fn enabling_global_switch_reconciles_existing_dashboard_before_first_poll() {
        let mut row = direct_battery_row();
        let unauthorized = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row.clone()],
        };
        let mut monitor = Monitor::default();
        assert!(monitor.reconcile(Some(&unauthorized)));
        assert!(matches!(monitor.status, Status::NeedsAuthorization));

        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let authorized = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row],
        };
        assert!(monitor.reconcile(Some(&authorized)));
        assert!(matches!(monitor.status, Status::AwaitingReading));
    }

    #[test]
    fn multi_device_battery_snapshot_table_tracks_multiple_devices_independently() {
        let mut mouse = direct_battery_row();
        mouse.plugin_id = "example.mouse".into();
        mouse.name = "Mouse".into();
        mouse.vendor_id = 0x1001;
        mouse.direct_permissions.settings.read = true;
        mouse.direct_permissions.background_battery = true;
        mouse.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut headset = direct_battery_row();
        headset.plugin_id = "example.headset".into();
        headset.name = "Headset".into();
        headset.vendor_id = 0x1002;
        headset.hid_topology = Some(HidTopologyEpoch::fixture([2, 1, 3, 1, 4, 1, 0, 0]));
        headset.direct_permissions.settings.read = true;
        headset.direct_permissions.background_battery = true;
        headset.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![mouse.clone(), headset.clone()],
        };
        let mut monitor = Monitor::default();
        let (samples, status) = Status::observe_filtered_table(
            &dashboard,
            |_| false,
            |row| match row.plugin_id.as_str() {
                "example.mouse" => BatteryReading::new(80, false).ok(),
                "example.headset" => BatteryReading::new(45, true).ok(),
                _ => None,
            },
        );
        assert!(monitor.finish_poll_table(monitor.revision, samples, status));
        assert_eq!(monitor.snapshot_count(), 2);
        assert_eq!(monitor.readout_for(&mouse).map(|r| r.percent), Some(80));
        assert_eq!(monitor.readout_for(&headset).map(|r| r.percent), Some(45));
        assert_eq!(
            monitor.readout_for(&headset).map(|r| r.charging),
            Some(true)
        );

        // Revoking mouse drops only mouse while preserving headset snapshot.
        dashboard.devices[0].direct_permissions.background_battery = false;
        assert!(monitor.reconcile(Some(&dashboard)));
        assert_eq!(monitor.snapshot_count(), 1);
        assert!(monitor.readout_for(&mouse).is_none());
        assert_eq!(monitor.readout_for(&headset).map(|r| r.percent), Some(45));

        // TargetStateUnknown for headset clears headset without panicking.
        let unknown = TargetStateUnknown::for_model(&headset);
        assert!(monitor.target_unknown(Some(&dashboard), &unknown));
        assert_eq!(monitor.snapshot_count(), 0);
        assert!(monitor.readout_for(&headset).is_none());
    }

    #[test]
    fn disabled_battery_toggle_performs_zero_reads_and_clears_table() {
        let mut row = direct_battery_row();
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row.clone()],
        };
        let mut monitor = Monitor::default();
        let (samples, status) = Status::observe_filtered_table(
            &dashboard,
            |_| false,
            |_| BatteryReading::new(90, false).ok(),
        );
        assert!(monitor.finish_poll_table(monitor.revision, samples, status));
        assert_eq!(monitor.snapshot_count(), 1);

        // Toggle off clears table and advances revision so no stale poll publishes.
        let stale_rev = monitor.revision;
        monitor.advance_revision();
        assert!(monitor.replace_status(Status::NoSupportedDevice));
        assert_eq!(monitor.snapshot_count(), 0);
        assert!(monitor.readout_for(&row).is_none());
        assert!(!monitor.finish_poll_table(stale_rev, BTreeMap::new(), Status::AwaitingReading));
    }
}
