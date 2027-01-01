use super::{Panel, TargetStateUnknown, Task};
use gpui_kit::Context;
#[cfg(test)]
use rigpanel_platform::SubDeviceDescriptor;
use rigpanel_platform::{
    BatteryReading, Connection, ConnectionEpoch, Dashboard, DeviceCategory,
    DirectAuthorizationEpoch, HidTopologyEpoch, KernelEventKind, LogicalDeviceId, MatchRole,
    ModelRow, PeripheralPushEvent, PeripheralPushPayload, PlatformContext, PowerSource,
    TelemetryEvent, probe_sub_devices_with, read_device_battery_with, sub_device_grant_state_with,
    subscribe_reports_with, unsubscribe_reports_with,
};
#[cfg(test)]
use std::collections::BTreeSet;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll, Waker},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const NORMAL_FALLBACK_INTERVAL: Duration = Duration::from_secs(60);
pub(crate) const ACTIVE_FALLBACK_INTERVAL: Duration = Duration::from_secs(30);
pub(crate) const PUSH_FRESHNESS_WINDOW: Duration = Duration::from_secs(180);
const READ_WINDOW: Duration = Duration::from_secs(4);

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

pub(crate) fn logical_device_key(id: &LogicalDeviceId) -> String {
    match &id.discriminator {
        Some(discriminator) => format!("{}/{discriminator}", id.plugin_id),
        None => id.plugin_id.clone(),
    }
}

pub(crate) fn row_logical_device(row: &ModelRow) -> LogicalDeviceId {
    row.telemetry
        .logical_device
        .clone()
        .unwrap_or_else(|| LogicalDeviceId::new(row.plugin_id.clone()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BatterySource {
    Push,
    FallbackPoll,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BatteryDeviceSnapshot {
    pub(crate) logical_device: LogicalDeviceId,
    pub(crate) plugin_id: String,
    pub(crate) subdevice_slot: Option<u16>,
    pub(crate) name: String,
    pub(crate) short_name: String,
    pub(crate) category: DeviceCategory,
    pub(crate) connection: Connection,
    pub(crate) percent: u8,
    pub(crate) charging: bool,
    pub(crate) power_saving: bool,
    pub(crate) voltage_mv: Option<u16>,
    pub(crate) source: BatterySource,
    pub(crate) updated_at_epoch_ms: u64,
}

impl BatteryDeviceSnapshot {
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
            self.name,
            self.percent,
            self.charging_label()
        )
    }

    pub(crate) fn logical_key(&self) -> String {
        logical_device_key(&self.logical_device)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PollSchedule {
    Disabled,
    PausedLockOrSleep,
    IdleNoEligible,
    NextDue { interval: Duration },
}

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
    pub(super) snapshot: BatteryDeviceSnapshot,
    plugin_id: String,
    fingerprint: Option<String>,
    epoch: ConnectionEpoch,
    authorization: BatteryAuthorization,
    sub_authorization: Option<DirectAuthorizationEpoch>,
}

impl Sample {
    fn from_snapshot(
        row: &ModelRow,
        snapshot: BatteryDeviceSnapshot,
        epoch: ConnectionEpoch,
        authorization: BatteryAuthorization,
        sub_authorization: Option<DirectAuthorizationEpoch>,
    ) -> Self {
        let readout = Readout {
            device: snapshot.name.clone(),
            percent: snapshot.percent,
            charging: snapshot.charging,
        };
        Self {
            readout,
            snapshot,
            plugin_id: row.plugin_id.clone(),
            fingerprint: row.content_sha256.clone(),
            epoch,
            authorization,
            sub_authorization,
        }
    }

    fn is_from(&self, id: &str, fingerprint: Option<&str>) -> bool {
        self.plugin_id == id && self.fingerprint.as_deref() == fingerprint
    }

    fn is_current(&self, row: &ModelRow) -> bool {
        let Some((epoch, auth)) = authorized_target(row) else {
            return false;
        };
        self.is_from(&row.plugin_id, row.content_sha256.as_deref())
            && epoch == self.epoch
            && auth == self.authorization
    }

    fn is_current_in_receiver(&self, row: &ModelRow) -> bool {
        let Some((epoch, auth)) = receiver_probe_target(row) else {
            return false;
        };
        self.sub_authorization.is_some()
            && self.is_from(&row.plugin_id, row.content_sha256.as_deref())
            && epoch == self.epoch
            && auth == self.authorization
    }

    fn push_is_fresh(&self, now_ms: u64) -> bool {
        self.snapshot.source == BatterySource::Push
            && now_ms.saturating_sub(self.snapshot.updated_at_epoch_ms)
                < PUSH_FRESHNESS_WINDOW.as_millis() as u64
    }

    fn prefers_over(&self, other: &Self) -> bool {
        (
            self.snapshot.updated_at_epoch_ms,
            self.snapshot.charging,
            self.snapshot.connection.is_v4_only(),
        ) > (
            other.snapshot.updated_at_epoch_ms,
            other.snapshot.charging,
            other.snapshot.connection.is_v4_only(),
        )
    }
}

fn insert_merged(samples: &mut BTreeMap<LogicalDeviceId, Sample>, candidate: Sample) {
    let key = candidate.snapshot.logical_device.clone();
    match samples.get(&key) {
        Some(existing) if !candidate.prefers_over(existing) => {}
        _ => {
            samples.insert(key, candidate);
        }
    }
}

#[derive(Default, Eq, PartialEq)]
pub(super) enum Status {
    #[default]
    NoSupportedDevice,
    DiscoveryUnavailable,
    NeedsAuthorization,
    AwaitingReading,
    Available(Box<Sample>),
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

fn receiver_probe_target(row: &ModelRow) -> Option<(ConnectionEpoch, BatteryAuthorization)> {
    if !row.connected
        || row.connected_count != 1
        || row.power_source != PowerSource::Battery
        || row.content_sha256.is_none()
        || row.telemetry.match_role != MatchRole::Receiver
        || !row.telemetry.sub_device_probe
        || !row.direct_permissions.settings.read
    {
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

pub(super) fn push_subscribable_target(row: &ModelRow, recovery_required: bool) -> bool {
    !recovery_required
        && !row.telemetry.push_report_aliases.is_empty()
        && authorized_target(row).is_some()
}

fn row_is_eligible(row: &ModelRow, recovery_required: bool) -> bool {
    !recovery_required && (authorized_target(row).is_some() || receiver_probe_target(row).is_some())
}

fn sample_fallback_interval(sample: Option<&Sample>, low_threshold: u8) -> Duration {
    match sample {
        Some(sample) if sample.snapshot.charging || sample.snapshot.percent <= low_threshold => {
            ACTIVE_FALLBACK_INTERVAL
        }
        _ => NORMAL_FALLBACK_INTERVAL,
    }
}

pub(super) fn compute_poll_schedule(
    enabled: bool,
    system_paused: bool,
    dashboard: Option<&Dashboard>,
    blocked: &[bool],
    samples: &BTreeMap<LogicalDeviceId, Sample>,
    low_threshold: u8,
    now_ms: u64,
) -> PollSchedule {
    if !enabled {
        return PollSchedule::Disabled;
    }
    if system_paused {
        return PollSchedule::PausedLockOrSleep;
    }
    let Some(dashboard) = dashboard else {
        return PollSchedule::IdleNoEligible;
    };
    let freshness_ms = PUSH_FRESHNESS_WINDOW.as_millis() as u64;
    let mut best: Option<Duration> = None;
    for (index, row) in dashboard.devices.iter().enumerate() {
        let recovery_required = blocked.get(index).copied().unwrap_or(false);
        if !row_is_eligible(row, recovery_required) {
            continue;
        }
        let interval = if receiver_probe_target(row).is_some() {
            let sub_samples: Vec<&Sample> = samples
                .values()
                .filter(|sample| sample.plugin_id == row.plugin_id)
                .collect();
            if sub_samples.is_empty() {
                NORMAL_FALLBACK_INTERVAL
            } else {
                sub_samples
                    .into_iter()
                    .map(|sample| sample_fallback_interval(Some(sample), low_threshold))
                    .min()
                    .unwrap_or(NORMAL_FALLBACK_INTERVAL)
            }
        } else {
            let logical = row_logical_device(row);
            let sample = samples.get(&logical);
            let push_capable = !row.telemetry.push_report_aliases.is_empty();
            if push_capable
                && let Some(sample) = sample
                && sample.push_is_fresh(now_ms)
            {
                let elapsed_ms = now_ms.saturating_sub(sample.snapshot.updated_at_epoch_ms);
                let remaining_ms = freshness_ms.saturating_sub(elapsed_ms).max(1_000);
                Duration::from_millis(remaining_ms)
            } else {
                sample_fallback_interval(sample, low_threshold)
            }
        };
        best = Some(best.map_or(interval, |current| current.min(interval)));
    }
    best.map_or(PollSchedule::IdleNoEligible, |interval| {
        PollSchedule::NextDue { interval }
    })
}

fn idle_status(dashboard: &Dashboard) -> Status {
    let mut saw_connected = false;
    let mut saw_authorized = false;
    let mut saw_needs_consent = false;
    for row in &dashboard.devices {
        if !connected_battery(row) && receiver_probe_target(row).is_none() {
            continue;
        }
        saw_connected = true;
        if authorized_target(row).is_some() || receiver_probe_target(row).is_some() {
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

fn primary_status(samples: &BTreeMap<LogicalDeviceId, Sample>, dashboard: &Dashboard) -> Status {
    samples.values().next().cloned().map_or_else(
        || idle_status(dashboard),
        |sample| Status::Available(Box::new(sample)),
    )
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
        existing: &BTreeMap<LogicalDeviceId, Sample>,
        now_ms: u64,
    ) -> (BTreeMap<LogicalDeviceId, Sample>, Self) {
        let mut samples = BTreeMap::new();
        for row in &dashboard.devices {
            let blocked = recovery_required(row);
            if let Some((epoch, authorization)) = pollable_target(row, blocked) {
                let logical = row_logical_device(row);
                // Push-first: keep a fresh push sample instead of issuing a redundant fallback read.
                if !row.telemetry.push_report_aliases.is_empty()
                    && let Some(prev) = existing.get(&logical)
                    && prev.is_current(row)
                    && prev.push_is_fresh(now_ms)
                {
                    insert_merged(&mut samples, prev.clone());
                    continue;
                }
                if let Some(reading) = read(row) {
                    let prev = existing
                        .get(&logical)
                        .filter(|sample| sample.is_current(row));
                    let candidate = Sample::from_snapshot(
                        row,
                        BatteryDeviceSnapshot {
                            logical_device: logical,
                            plugin_id: row.plugin_id.clone(),
                            subdevice_slot: row.telemetry.subdevice_slot,
                            name: row.name.clone(),
                            short_name: row.short_name.clone(),
                            category: row.category,
                            connection: row.connection,
                            percent: reading.percent(),
                            charging: reading.charging(),
                            power_saving: prev.is_some_and(|sample| sample.snapshot.power_saving),
                            voltage_mv: prev.and_then(|sample| sample.snapshot.voltage_mv),
                            source: BatterySource::FallbackPoll,
                            updated_at_epoch_ms: now_ms,
                        },
                        epoch,
                        authorization,
                        None,
                    );
                    insert_merged(&mut samples, candidate);
                }
            }
        }
        let status = primary_status(&samples, dashboard);
        (samples, status)
    }

    #[cfg(test)]
    fn observe_filtered(
        dashboard: &Dashboard,
        recovery_required: impl FnMut(&ModelRow) -> bool,
        read: impl FnMut(&ModelRow) -> Option<BatteryReading>,
    ) -> Self {
        Self::observe_filtered_table(
            dashboard,
            recovery_required,
            read,
            &BTreeMap::new(),
            now_epoch_ms(),
        )
        .1
    }

    #[cfg(test)]
    fn readout(&self) -> Option<&Readout> {
        match self {
            Self::Available(sample) => Some(&sample.readout),
            _ => None,
        }
    }
}

#[derive(Default)]
struct PauseWakeState {
    notified: bool,
    waker: Option<Waker>,
}

#[derive(Default)]
struct PauseWake {
    state: Mutex<PauseWakeState>,
}

impl PauseWake {
    fn notify(&self) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.notified = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn clear(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.notified = false;
    }

    fn wait(&self) -> PauseWakeFuture<'_> {
        PauseWakeFuture { wake: self }
    }
}

struct PauseWakeFuture<'a> {
    wake: &'a PauseWake,
}

impl Future for PauseWakeFuture<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        let mut state = self.wake.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.notified {
            state.notified = false;
            Poll::Ready(())
        } else {
            state.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

impl Drop for PauseWakeFuture<'_> {
    fn drop(&mut self) {
        let mut state = self.wake.state.lock().unwrap_or_else(|e| e.into_inner());
        state.waker = None;
    }
}

/// Multi-device push-first battery snapshot table keyed by [`LogicalDeviceId`],
/// supporting dual-mode deduplication, 1-to-N receiver sub-devices, and
/// strict authorization/epoch/topology eviction.
#[derive(Default)]
pub(crate) struct Monitor {
    samples: BTreeMap<LogicalDeviceId, Sample>,
    status: Status,
    revision: u64,
    system_paused: bool,
    pause_wake: Arc<PauseWake>,
    task: Option<Task<()>>,
}

impl Monitor {
    fn advance_revision(&mut self) {
        // Work started before a newer dashboard or permission event cannot publish.
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn taskbar_snapshots(&self) -> Vec<BatteryDeviceSnapshot> {
        self.samples
            .values()
            .filter(|sample| sample.snapshot.percent <= 100)
            .map(|sample| sample.snapshot.clone())
            .collect()
    }

    #[allow(dead_code)]
    pub(crate) fn is_system_paused(&self) -> bool {
        self.system_paused
    }

    fn replace_status(&mut self, status: Status) -> bool {
        let changed = self.status != status;
        match &status {
            Status::Available(sample) => {
                self.samples.clear();
                self.samples
                    .insert(sample.snapshot.logical_device.clone(), (**sample).clone());
            }
            _ => {
                self.samples.clear();
            }
        }
        self.status = status;
        changed
    }

    fn replace_table(
        &mut self,
        samples: BTreeMap<LogicalDeviceId, Sample>,
        status: Status,
    ) -> bool {
        let changed = self.samples != samples || self.status != status;
        self.samples = samples;
        self.status = status;
        changed
    }

    fn sync_status_from_samples(&mut self, dashboard: &Dashboard) -> bool {
        let next = primary_status(&self.samples, dashboard);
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
        let blocked: Vec<bool> = dashboard
            .devices
            .iter()
            .map(&mut recovery_required)
            .collect();
        let before_len = self.samples.len();
        self.samples.retain(|_, sample| {
            dashboard
                .devices
                .iter()
                .zip(&blocked)
                .any(|(row, &is_blocked)| {
                    !is_blocked && (sample.is_current(row) || sample.is_current_in_receiver(row))
                })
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
        let before_len = self.samples.len();
        self.samples.retain(|_, sample| {
            if !sample.is_from(id, fingerprint) {
                return true;
            }
            current.is_some_and(|row| {
                !recovery_required && (sample.is_current(row) || sample.is_current_in_receiver(row))
            })
        });
        let removed = self.samples.len() != before_len;
        if let Some(primary) = self.samples.values().next().cloned() {
            let next = Status::Available(Box::new(primary));
            let changed = self.status != next;
            self.status = next;
            return removed || changed;
        }
        if !removed {
            if let Some(row) = current
                && (connected_battery(row) || receiver_probe_target(row).is_some())
            {
                let next = if pollable_target(row, recovery_required).is_none()
                    && receiver_probe_target(row).is_none()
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
            let next = if !connected_battery(row) && receiver_probe_target(row).is_none() {
                Status::NoSupportedDevice
            } else if pollable_target(row, recovery_required).is_none()
                && receiver_probe_target(row).is_none()
                && !has_battery_consent(row)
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
            .map_or(Status::AwaitingReading, |sample| {
                Status::Available(Box::new(sample))
            });
        self.status = next;
        true
    }

    fn apply_push_event(
        &mut self,
        dashboard: Option<&Dashboard>,
        mut recovery_required: impl FnMut(&ModelRow) -> bool,
        event: &PeripheralPushEvent,
        now_ms: u64,
    ) -> bool {
        if self.system_paused {
            return false;
        }
        let Some(dashboard) = dashboard else {
            return false;
        };
        let Some((row, epoch, authorization)) = dashboard.devices.iter().find_map(|row| {
            if row.plugin_id != event.plugin_id
                || row.vendor_id != event.usb.vid
                || row.product_id != event.usb.pid
                || recovery_required(row)
            {
                return None;
            }
            let (epoch, auth) = authorized_target(row)?;
            if event.attachment != [0u64; 8] && !auth.topology.matches_attachment(event.attachment)
            {
                return None;
            }
            if !row.telemetry.push_report_aliases.is_empty()
                && !event.collection_alias.is_empty()
                && !row
                    .telemetry
                    .push_report_aliases
                    .iter()
                    .any(|alias| alias == &event.collection_alias)
            {
                return None;
            }
            Some((row, epoch, auth))
        }) else {
            return false;
        };
        let logical_device = if event.subdevice_slot == 0 {
            row_logical_device(row)
        } else {
            let Some(found) = self.samples.iter().find_map(|(key, sample)| {
                (sample.plugin_id == event.plugin_id
                    && sample.snapshot.subdevice_slot == Some(event.subdevice_slot))
                .then(|| key.clone())
            }) else {
                return false;
            };
            found
        };

        let changed = match &event.payload {
            PeripheralPushPayload::Telemetry(TelemetryEvent::Battery(reading)) => {
                if reading.percent() > 100 {
                    return false;
                }
                let prev = self.samples.get(&logical_device);
                let sample = Sample::from_snapshot(
                    row,
                    BatteryDeviceSnapshot {
                        logical_device: logical_device.clone(),
                        plugin_id: row.plugin_id.clone(),
                        subdevice_slot: if event.subdevice_slot == 0 {
                            row.telemetry.subdevice_slot
                        } else {
                            Some(event.subdevice_slot)
                        },
                        name: prev.map_or_else(|| row.name.clone(), |s| s.snapshot.name.clone()),
                        short_name: prev.map_or_else(
                            || row.short_name.clone(),
                            |s| s.snapshot.short_name.clone(),
                        ),
                        category: row.category,
                        connection: row.connection,
                        percent: reading.percent(),
                        charging: reading.charging(),
                        power_saving: prev.is_some_and(|s| s.snapshot.power_saving),
                        voltage_mv: prev.and_then(|s| s.snapshot.voltage_mv),
                        source: BatterySource::Push,
                        updated_at_epoch_ms: now_ms,
                    },
                    epoch,
                    authorization,
                    prev.and_then(|s| s.sub_authorization),
                );
                let prev_same = prev == Some(&sample);
                self.samples.insert(logical_device, sample);
                !prev_same
            }
            PeripheralPushPayload::Telemetry(TelemetryEvent::BatteryPercent { percent }) => {
                if *percent > 100 {
                    return false;
                }
                let prev = self.samples.get(&logical_device);
                let sample = Sample::from_snapshot(
                    row,
                    BatteryDeviceSnapshot {
                        logical_device: logical_device.clone(),
                        plugin_id: row.plugin_id.clone(),
                        subdevice_slot: if event.subdevice_slot == 0 {
                            row.telemetry.subdevice_slot
                        } else {
                            Some(event.subdevice_slot)
                        },
                        name: prev.map_or_else(|| row.name.clone(), |s| s.snapshot.name.clone()),
                        short_name: prev.map_or_else(
                            || row.short_name.clone(),
                            |s| s.snapshot.short_name.clone(),
                        ),
                        category: row.category,
                        connection: row.connection,
                        percent: *percent,
                        charging: prev.is_some_and(|s| s.snapshot.charging),
                        power_saving: prev.is_some_and(|s| s.snapshot.power_saving),
                        voltage_mv: prev.and_then(|s| s.snapshot.voltage_mv),
                        source: BatterySource::Push,
                        updated_at_epoch_ms: now_ms,
                    },
                    epoch,
                    authorization,
                    prev.and_then(|s| s.sub_authorization),
                );
                let prev_same = prev == Some(&sample);
                self.samples.insert(logical_device, sample);
                !prev_same
            }
            PeripheralPushPayload::Telemetry(TelemetryEvent::Charging { charging }) => {
                let Some(existing) = self.samples.get_mut(&logical_device) else {
                    return false;
                };
                let changed = existing.snapshot.charging != *charging
                    || existing.snapshot.source != BatterySource::Push;
                existing.snapshot.charging = *charging;
                existing.readout.charging = *charging;
                existing.snapshot.source = BatterySource::Push;
                existing.snapshot.updated_at_epoch_ms = now_ms;
                changed
            }
            PeripheralPushPayload::Telemetry(TelemetryEvent::PowerSaving { enabled }) => {
                let Some(existing) = self.samples.get_mut(&logical_device) else {
                    return false;
                };
                let changed = existing.snapshot.power_saving != *enabled;
                existing.snapshot.power_saving = *enabled;
                existing.snapshot.source = BatterySource::Push;
                existing.snapshot.updated_at_epoch_ms = now_ms;
                changed
            }
            PeripheralPushPayload::Telemetry(TelemetryEvent::WirelessConnected {
                connected,
                ..
            }) => {
                if !connected {
                    self.samples.remove(&logical_device).is_some()
                } else if let Some(existing) = self.samples.get_mut(&logical_device) {
                    existing.snapshot.source = BatterySource::Push;
                    existing.snapshot.updated_at_epoch_ms = now_ms;
                    true
                } else {
                    false
                }
            }
            _ => return false,
        };
        let status_changed = self.sync_status_from_samples(dashboard);
        changed || status_changed
    }

    #[cfg(test)]
    fn apply_sub_device_probe(
        &mut self,
        row: &ModelRow,
        descriptors: &[SubDeviceDescriptor],
        mut grant_epoch: impl FnMut(&LogicalDeviceId) -> Option<DirectAuthorizationEpoch>,
        mut read_battery: impl FnMut(&SubDeviceDescriptor) -> Option<BatteryReading>,
        now_ms: u64,
    ) -> bool {
        let Some((epoch, authorization)) = receiver_probe_target(row) else {
            return false;
        };
        let mut online_ids = BTreeSet::new();
        let mut changed = false;
        for desc in descriptors {
            if !desc.online {
                if self.samples.remove(&desc.logical_device).is_some() {
                    changed = true;
                }
                continue;
            }
            let Some(sub_auth) = grant_epoch(&desc.logical_device) else {
                if self.samples.remove(&desc.logical_device).is_some() {
                    changed = true;
                }
                continue;
            };
            online_ids.insert(desc.logical_device.clone());
            let Some(reading) = read_battery(desc) else {
                if self.samples.remove(&desc.logical_device).is_some() {
                    changed = true;
                }
                continue;
            };
            let prev = self.samples.get(&desc.logical_device);
            let sample = Sample::from_snapshot(
                row,
                BatteryDeviceSnapshot {
                    logical_device: desc.logical_device.clone(),
                    plugin_id: row.plugin_id.clone(),
                    subdevice_slot: Some(desc.slot),
                    name: desc.display_name.clone(),
                    short_name: desc.display_name.clone(),
                    category: row.category,
                    connection: row.connection,
                    percent: reading.percent(),
                    charging: reading.charging(),
                    power_saving: prev.is_some_and(|s| s.snapshot.power_saving),
                    voltage_mv: prev.and_then(|s| s.snapshot.voltage_mv),
                    source: BatterySource::FallbackPoll,
                    updated_at_epoch_ms: now_ms,
                },
                epoch.clone(),
                authorization.clone(),
                Some(sub_auth),
            );
            if prev != Some(&sample) {
                self.samples.insert(desc.logical_device.clone(), sample);
                changed = true;
            }
        }
        let before_len = self.samples.len();
        self.samples
            .retain(|key, sample| sample.plugin_id != row.plugin_id || online_ids.contains(key));
        changed || self.samples.len() != before_len
    }

    fn set_system_paused(&mut self, paused: bool) -> bool {
        if self.system_paused == paused {
            return false;
        }
        self.system_paused = paused;
        self.advance_revision();
        true
    }

    fn readout_for(&self, row: &ModelRow) -> Option<&Readout> {
        let logical = row_logical_device(row);
        self.samples
            .get(&logical)
            .filter(|sample| sample.is_current(row))
            .map(|sample| &sample.readout)
    }

    #[cfg(test)]
    pub(super) fn snapshot_count(&self) -> usize {
        self.samples.len()
    }

    #[cfg(test)]
    pub(crate) fn bridge_poll_table(
        &mut self,
        dashboard: &Dashboard,
        read: impl FnMut(&ModelRow) -> Option<BatteryReading>,
        now_ms: u64,
    ) -> bool {
        let (samples, status) =
            Status::observe_filtered_table(dashboard, |_| false, read, &self.samples, now_ms);
        self.finish_poll_table(self.revision, samples, status)
    }

    #[cfg(test)]
    pub(crate) fn bridge_apply_push(
        &mut self,
        dashboard: Option<&Dashboard>,
        event: &PeripheralPushEvent,
        now_ms: u64,
    ) -> bool {
        self.apply_push_event(dashboard, |_| false, event, now_ms)
    }

    #[cfg(test)]
    pub(crate) fn bridge_apply_sub_devices(
        &mut self,
        row: &ModelRow,
        descriptors: &[SubDeviceDescriptor],
        grant_epoch: impl FnMut(&LogicalDeviceId) -> Option<DirectAuthorizationEpoch>,
        read_battery: impl FnMut(&SubDeviceDescriptor) -> Option<BatteryReading>,
        now_ms: u64,
    ) -> bool {
        self.apply_sub_device_probe(row, descriptors, grant_epoch, read_battery, now_ms)
    }

    #[cfg(test)]
    pub(crate) fn bridge_reconcile(&mut self, dashboard: Option<&Dashboard>) -> bool {
        self.reconcile(dashboard)
    }

    #[cfg(test)]
    pub(crate) fn bridge_model(
        id: &str,
        name: &str,
        category: DeviceCategory,
        power: PowerSource,
        connected_count: usize,
        has_config: bool,
    ) -> ModelRow {
        super::smoke::model(id, name, category, power, connected_count, has_config)
    }

    #[cfg(test)]
    fn finish_poll(&mut self, revision: u64, status: Status) -> bool {
        self.revision == revision && self.replace_status(status)
    }

    fn finish_poll_table(
        &mut self,
        revision: u64,
        samples: BTreeMap<LogicalDeviceId, Sample>,
        status: Status,
    ) -> bool {
        self.revision == revision && self.replace_table(samples, status)
    }
}

fn poll_filtered_table(
    ctx: &PlatformContext,
    dashboard: &Dashboard,
    blocked: &[bool],
    existing: &BTreeMap<LogicalDeviceId, Sample>,
    now_ms: u64,
) -> (BTreeMap<LogicalDeviceId, Sample>, Status) {
    let deadline = Instant::now() + READ_WINDOW;
    let mut index = 0;
    let (mut samples, _) = Status::observe_filtered_table(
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
        existing,
        now_ms,
    );
    // Probe 1-to-N receivers with authorized online sub-devices.
    for (idx, row) in dashboard.devices.iter().enumerate() {
        let recovery_required = blocked.get(idx).copied().unwrap_or(false);
        if recovery_required || Instant::now() >= deadline {
            continue;
        }
        let Some((epoch, authorization)) = receiver_probe_target(row) else {
            continue;
        };
        let Some(sha) = row.content_sha256.as_deref() else {
            continue;
        };
        let Ok(descriptors) = probe_sub_devices_with(ctx, row) else {
            continue;
        };
        for desc in descriptors {
            if !desc.online || Instant::now() >= deadline {
                continue;
            }
            let Ok(grant) =
                sub_device_grant_state_with(ctx, &row.plugin_id, sha, &desc.logical_device)
            else {
                continue;
            };
            if !grant.permissions.settings.read || !grant.permissions.background_battery {
                continue;
            }
            let mut sub_row = row.clone();
            sub_row.telemetry.logical_device = Some(desc.logical_device.clone());
            sub_row.telemetry.subdevice_slot = Some(desc.slot);
            if let Ok(reading) = read_device_battery_with(ctx, &sub_row) {
                let candidate = Sample::from_snapshot(
                    row,
                    BatteryDeviceSnapshot {
                        logical_device: desc.logical_device,
                        plugin_id: row.plugin_id.clone(),
                        subdevice_slot: Some(desc.slot),
                        name: desc.display_name.clone(),
                        short_name: desc.display_name,
                        category: row.category,
                        connection: row.connection,
                        percent: reading.percent(),
                        charging: reading.charging(),
                        power_saving: false,
                        voltage_mv: None,
                        source: BatterySource::FallbackPoll,
                        updated_at_epoch_ms: now_ms,
                    },
                    epoch.clone(),
                    authorization.clone(),
                    Some(grant.authorization),
                );
                insert_merged(&mut samples, candidate);
            }
        }
    }
    let status = primary_status(&samples, dashboard);
    (samples, status)
}

fn sync_push_subscriptions(
    ctx: &PlatformContext,
    active: &mut BTreeMap<String, (ModelRow, Vec<String>)>,
    dashboard: Option<&Dashboard>,
    blocked: &[bool],
    paused: bool,
) {
    let mut desired: BTreeMap<String, (ModelRow, Vec<String>)> = BTreeMap::new();
    if !paused && let Some(dashboard) = dashboard {
        for (idx, row) in dashboard.devices.iter().enumerate() {
            let recovery_required = blocked.get(idx).copied().unwrap_or(false);
            if push_subscribable_target(row, recovery_required) {
                desired.insert(
                    row.plugin_id.clone(),
                    (row.clone(), row.telemetry.push_report_aliases.clone()),
                );
            }
        }
    }
    // Unsubscribe removed or revoked plugins/aliases.
    let old_keys: Vec<String> = active.keys().cloned().collect();
    for plugin_id in old_keys {
        let Some((old_row, old_aliases)) = active.get(&plugin_id) else {
            continue;
        };
        let desired_aliases = desired
            .get(&plugin_id)
            .map(|(_, aliases)| aliases.as_slice());
        for alias in old_aliases {
            let still_wanted = desired_aliases.is_some_and(|list| list.contains(alias));
            if !still_wanted {
                let _ = unsubscribe_reports_with(ctx, old_row, alias);
            }
        }
    }
    // Subscribe newly authorized aliases.
    for (plugin_id, (row, aliases)) in &desired {
        let existing_aliases = active.get(plugin_id).map(|(_, list)| list.as_slice());
        for alias in aliases {
            let already_active = existing_aliases.is_some_and(|list| list.contains(alias));
            if !already_active {
                let _ = subscribe_reports_with(ctx, row, alias);
            }
        }
    }
    *active = desired;
}

enum Selected4<A, B, C, D> {
    First(A),
    Second(B),
    Third(C),
    Fourth(D),
}

struct Select4<A, B, C, D> {
    first: Option<Pin<Box<A>>>,
    second: Option<Pin<Box<B>>>,
    third: Option<Pin<Box<C>>>,
    fourth: Option<Pin<Box<D>>>,
}

impl<A, B, C, D> Future for Select4<A, B, C, D>
where
    A: Future,
    B: Future,
    C: Future,
    D: Future,
{
    type Output = Option<Selected4<A::Output, B::Output, C::Output, D::Output>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        let mut any_pending = false;
        if let Some(fut) = self.first.as_mut() {
            match fut.as_mut().poll(cx) {
                Poll::Ready(val) => return Poll::Ready(Some(Selected4::First(val))),
                Poll::Pending => any_pending = true,
            }
        }
        if let Some(fut) = self.second.as_mut() {
            match fut.as_mut().poll(cx) {
                Poll::Ready(val) => return Poll::Ready(Some(Selected4::Second(val))),
                Poll::Pending => any_pending = true,
            }
        }
        if let Some(fut) = self.third.as_mut() {
            match fut.as_mut().poll(cx) {
                Poll::Ready(val) => return Poll::Ready(Some(Selected4::Third(val))),
                Poll::Pending => any_pending = true,
            }
        }
        if let Some(fut) = self.fourth.as_mut() {
            match fut.as_mut().poll(cx) {
                Poll::Ready(val) => return Poll::Ready(Some(Selected4::Fourth(val))),
                Poll::Pending => any_pending = true,
            }
        }
        if any_pending {
            Poll::Pending
        } else {
            Poll::Ready(None)
        }
    }
}

impl Panel {
    pub(super) fn battery_status(&self) -> &Status {
        &self.battery.status
    }

    pub(super) fn battery_snapshots(&self) -> Vec<BatteryDeviceSnapshot> {
        if self.app_settings().show_battery_in_taskbar {
            self.battery.taskbar_snapshots()
        } else {
            Vec::new()
        }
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

    pub(super) fn set_system_paused_from_taskbar(&mut self, paused: bool, cx: &mut Context<Self>) {
        if self.battery.set_system_paused(paused) {
            self.battery.pause_wake.notify();
            let dashboard = self.dashboard.clone();
            self.refresh_automation_report_subscriptions(dashboard.as_ref(), cx);
        }
    }

    fn publish_battery(&self, cx: &mut Context<Self>) {
        let snapshots = self.battery_snapshots();
        self.set_tray_battery(&snapshots);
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
                    &self.battery.samples,
                    now_epoch_ms(),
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
            } else {
                self.set_tray_battery(&[]);
            }
            if let Some(platform_ctx) = self.platform_ctx.clone()
                && let Some(dashboard) = self.dashboard.clone()
            {
                let automation_subs = self.automation_report_subs.clone();
                cx.background_executor()
                    .spawn(async move {
                        let skip = automation_subs.owned_keys();
                        for row in &dashboard.devices {
                            if !push_subscribable_target(row, false) {
                                continue;
                            }
                            for alias in &row.telemetry.push_report_aliases {
                                if skip.contains(&(row.plugin_id.clone(), alias.clone())) {
                                    continue;
                                }
                                let _ = unsubscribe_reports_with(&platform_ctx, row, alias);
                            }
                        }
                    })
                    .detach();
            }
            let dashboard = self.dashboard.clone();
            self.refresh_automation_report_subscriptions(dashboard.as_ref(), cx);
            return;
        }
        #[cfg(test)]
        if self.synthetic {
            let dashboard = self.dashboard.take();
            let changed = self.observe_synthetic_status(dashboard.as_ref());
            self.dashboard = dashboard;
            if changed {
                self.publish_battery(cx);
            } else {
                self.set_tray_battery(&self.battery_snapshots());
            }
            return;
        }
        let dashboard = self.dashboard.clone();
        self.refresh_automation_report_subscriptions(dashboard.as_ref(), cx);
        if self.battery.task.is_none() {
            if self.dashboard.is_some()
                && self
                    .battery
                    .reconcile_filtered(self.dashboard.as_ref(), |row| {
                        self.read_recovery.required(row)
                    })
            {
                self.publish_battery(cx);
            } else {
                self.set_tray_battery(&self.battery_snapshots());
            }
            let Some(platform_ctx) = self.platform_ctx.clone() else {
                return;
            };
            let bus = platform_ctx.event_bus().ok();
            let kernel_sub = bus.as_ref().map(|bus| bus.subscribe());
            let push_sub = bus.as_ref().map(|bus| bus.subscribe_push());
            let pause_wake = Arc::clone(&self.battery.pause_wake);
            pause_wake.clear();
            let executor = cx.background_executor().clone();
            self.battery.task = Some(cx.spawn(async move |view, cx| {
                let mut active_subscriptions: BTreeMap<String, (ModelRow, Vec<String>)> =
                    BTreeMap::new();
                let mut needs_refresh_and_poll = true;
                loop {
                    let Ok((revision, paused, low_threshold, cached_dashboard)) =
                        view.update(cx, |view, _| {
                            (
                                view.battery.revision,
                                view.battery.system_paused,
                                view.app_settings().taskbar_low_battery_threshold,
                                view.dashboard.clone(),
                            )
                        })
                    else {
                        break;
                    };

                    let mut active_dashboard = cached_dashboard;
                    let mut schedule = PollSchedule::IdleNoEligible;

                    if paused {
                        if !active_subscriptions.is_empty() {
                            let ctx = platform_ctx.clone();
                            let mut taken = std::mem::take(&mut active_subscriptions);
                            executor
                                .spawn(async move {
                                    sync_push_subscriptions(&ctx, &mut taken, None, &[], true);
                                })
                                .await;
                        }
                        schedule = PollSchedule::PausedLockOrSleep;
                    } else if needs_refresh_and_poll {
                        let ctx = platform_ctx.clone();
                        let dashboard = executor
                            .spawn(async move { rigpanel_platform::refresh_with(&ctx).ok() })
                            .await;
                        let Ok(plan) = view.update(cx, |view, cx| {
                            if view.battery.revision != revision || view.battery.system_paused {
                                return None;
                            }
                            if view.battery.reconcile_filtered(dashboard.as_ref(), |row| {
                                view.read_recovery.required(row)
                            }) {
                                view.publish_battery(cx);
                            }
                            let blocked = dashboard
                                .as_ref()
                                .map(|dashboard| {
                                    dashboard
                                        .devices
                                        .iter()
                                        .map(|row| view.read_recovery.required(row))
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default();
                            let existing = view.battery.samples.clone();
                            Some((dashboard, blocked, existing))
                        }) else {
                            break;
                        };
                        let Some((dashboard, next_blocked, existing)) = plan else {
                            continue;
                        };
                        active_dashboard = dashboard.clone();
                        let blocked = next_blocked;

                        let ctx = platform_ctx.clone();
                        let dash_for_sub = dashboard.clone();
                        let blocked_for_sub = blocked.clone();
                        let mut subs_moved = std::mem::take(&mut active_subscriptions);
                        active_subscriptions = executor
                            .spawn(async move {
                                sync_push_subscriptions(
                                    &ctx,
                                    &mut subs_moved,
                                    dash_for_sub.as_ref(),
                                    &blocked_for_sub,
                                    false,
                                );
                                subs_moved
                            })
                            .await;

                        let now_ms = now_epoch_ms();
                        let has_pollable = dashboard.as_ref().is_some_and(|dashboard| {
                            dashboard.devices.iter().zip(&blocked).any(
                                |(row, &recovery_required)| row_is_eligible(row, recovery_required),
                            )
                        });
                        if has_pollable && let Some(dashboard) = dashboard {
                            let ctx = platform_ctx.clone();
                            let blocked_clone = blocked.clone();
                            let (samples, status) = executor
                                .spawn(async move {
                                    poll_filtered_table(
                                        &ctx,
                                        &dashboard,
                                        &blocked_clone,
                                        &existing,
                                        now_ms,
                                    )
                                })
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

                        let Ok(next_schedule) = view.update(cx, |view, _| {
                            compute_poll_schedule(
                                view.app_settings().show_battery_in_taskbar,
                                view.battery.system_paused,
                                active_dashboard.as_ref(),
                                &blocked,
                                &view.battery.samples,
                                low_threshold,
                                now_epoch_ms(),
                            )
                        }) else {
                            break;
                        };
                        schedule = next_schedule;
                        needs_refresh_and_poll = false;
                    } else if let Some(ref dashboard) = active_dashboard {
                        let Ok(next_schedule) = view.update(cx, |view, _| {
                            let blocked: Vec<bool> = dashboard
                                .devices
                                .iter()
                                .map(|row| view.read_recovery.required(row))
                                .collect();
                            compute_poll_schedule(
                                view.app_settings().show_battery_in_taskbar,
                                view.battery.system_paused,
                                Some(dashboard),
                                &blocked,
                                &view.battery.samples,
                                low_threshold,
                                now_epoch_ms(),
                            )
                        }) else {
                            break;
                        };
                        schedule = next_schedule;
                    }

                    let timer = match schedule {
                        PollSchedule::NextDue { interval } => Some(executor.timer(interval)),
                        PollSchedule::Disabled
                        | PollSchedule::PausedLockOrSleep
                        | PollSchedule::IdleNoEligible => None,
                    };
                    let raced = Select4 {
                        first: kernel_sub.as_ref().map(|sub| Box::pin(sub.next_event())),
                        second: push_sub.as_ref().map(|sub| Box::pin(sub.next_event())),
                        third: timer.map(Box::pin),
                        fourth: Some(Box::pin(pause_wake.wait())),
                    }
                    .await;
                    match raced {
                        Some(Selected4::First(Some(event))) => {
                            if is_plugins_invalidation(event.kind) {
                                platform_ctx.invalidate_plugin_cache();
                            }
                            match event.kind {
                                KernelEventKind::PowerSuspend | KernelEventKind::SessionLock => {
                                    let _ = view.update(cx, |view, _| {
                                        view.battery.set_system_paused(true);
                                    });
                                    needs_refresh_and_poll = false;
                                }
                                KernelEventKind::PowerResume | KernelEventKind::SessionUnlock => {
                                    let _ = view.update(cx, |view, _| {
                                        view.battery.set_system_paused(false);
                                    });
                                    needs_refresh_and_poll = true;
                                }
                                KernelEventKind::UsbOrHidTopology
                                | KernelEventKind::PluginsDirectory
                                | KernelEventKind::GrantsDirectory
                                | KernelEventKind::DirectoryOverflow { .. }
                                | KernelEventKind::DirectoryError { .. }
                                | KernelEventKind::DirectoryParentReplaced { .. } => {
                                    needs_refresh_and_poll = true;
                                }
                                KernelEventKind::PowerState => {
                                    // Legacy coarse power hint does not force blind polling.
                                }
                            }
                        }
                        Some(Selected4::First(None)) => break,
                        Some(Selected4::Second(Some(push_event))) => {
                            let _ = view.update(cx, |view, cx| {
                                if view.battery.apply_push_event(
                                    view.dashboard.as_ref(),
                                    |row| view.read_recovery.required(row),
                                    &push_event,
                                    now_epoch_ms(),
                                ) {
                                    view.publish_battery(cx);
                                }
                            });
                            needs_refresh_and_poll = false;
                        }
                        Some(Selected4::Second(None)) => break,
                        Some(Selected4::Third(())) => {
                            needs_refresh_and_poll = true;
                        }
                        Some(Selected4::Fourth(())) => {
                            let Ok(paused) = view.update(cx, |view, _| view.battery.system_paused)
                            else {
                                break;
                            };
                            needs_refresh_and_poll = !paused;
                        }
                        None => break,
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
    use rigpanel_platform::{DeviceCategory, PowerSource, UsbId};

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
        row.telemetry.logical_device = Some(LogicalDeviceId::new("fixture.wireless"));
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
        dashboard.devices[0].telemetry.logical_device =
            Some(LogicalDeviceId::new("fixture.another"));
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

        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::NeedsAuthorization
        ));

        dashboard.devices[0].direct_permissions.settings.read = true;
        dashboard.devices[0].direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::NeedsAuthorization
        ));

        dashboard.devices[0].direct_permissions.settings.read = false;
        dashboard.devices[0].direct_permissions.background_battery = true;
        assert!(matches!(
            Status::observe(&dashboard, no_read),
            Status::NeedsAuthorization
        ));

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

        let failed = Status::observe(&dashboard, |_| None);
        assert!(monitor.finish_poll(monitor.revision, failed));
        assert!(matches!(monitor.status, Status::AwaitingReading));
        assert!(monitor.status.readout().is_none());
        assert!(monitor.readout_for(&dashboard.devices[0]).is_none());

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

        let mut revoked_battery = base.clone();
        revoked_battery.direct_permissions.background_battery = false;
        revoked_battery.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));

        let mut revoked_read = base.clone();
        revoked_read.direct_permissions.settings.read = false;
        revoked_read.direct_permissions.background_battery = false;
        revoked_read.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));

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
        mouse.telemetry.logical_device = Some(LogicalDeviceId::new("example.mouse"));
        mouse.vendor_id = 0x1001;
        mouse.direct_permissions.settings.read = true;
        mouse.direct_permissions.background_battery = true;
        mouse.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut headset = direct_battery_row();
        headset.plugin_id = "example.headset".into();
        headset.name = "Headset".into();
        headset.telemetry.logical_device = Some(LogicalDeviceId::new("example.headset"));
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
            &BTreeMap::new(),
            1_000,
        );
        assert!(monitor.finish_poll_table(monitor.revision, samples, status));
        assert_eq!(monitor.snapshot_count(), 2);
        assert_eq!(monitor.readout_for(&mouse).map(|r| r.percent), Some(80));
        assert_eq!(monitor.readout_for(&headset).map(|r| r.percent), Some(45));
        assert_eq!(
            monitor.readout_for(&headset).map(|r| r.charging),
            Some(true)
        );

        dashboard.devices[0].direct_permissions.background_battery = false;
        assert!(monitor.reconcile(Some(&dashboard)));
        assert_eq!(monitor.snapshot_count(), 1);
        assert!(monitor.readout_for(&mouse).is_none());
        assert_eq!(monitor.readout_for(&headset).map(|r| r.percent), Some(45));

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
            &BTreeMap::new(),
            1_000,
        );
        assert!(monitor.finish_poll_table(monitor.revision, samples, status));
        assert_eq!(monitor.snapshot_count(), 1);

        let stale_rev = monitor.revision;
        monitor.advance_revision();
        assert!(monitor.replace_status(Status::NoSupportedDevice));
        assert_eq!(monitor.snapshot_count(), 0);
        assert!(monitor.readout_for(&row).is_none());
        assert!(!monitor.finish_poll_table(stale_rev, BTreeMap::new(), Status::AwaitingReading));
    }

    fn push_event(
        row: &ModelRow,
        alias: &str,
        attachment: [u64; 8],
        payload: PeripheralPushPayload,
    ) -> PeripheralPushEvent {
        PeripheralPushEvent {
            plugin_id: row.plugin_id.clone(),
            collection_alias: alias.into(),
            usb: UsbId {
                vid: row.vendor_id,
                pid: row.product_id,
            },
            subdevice_slot: 0,
            attachment,
            payload,
        }
    }

    #[test]
    fn push_first_validates_attachment_updates_state_and_evicts_on_wireless_disconnect() {
        let mut row = direct_battery_row();
        row.telemetry.push_report_aliases = vec!["events".into()];
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row.clone()],
        };
        let mut monitor = Monitor::default();

        // Wrong attachment proof is rejected without modifying state.
        let bad = push_event(
            &row,
            "events",
            [9, 9, 9, 9, 9, 9, 9, 9],
            PeripheralPushPayload::Telemetry(TelemetryEvent::Battery(
                BatteryReading::new(50, false).unwrap(),
            )),
        );
        assert!(!monitor.apply_push_event(Some(&dashboard), |_| false, &bad, 10_000));
        assert_eq!(monitor.snapshot_count(), 0);

        // Wrong alias is rejected.
        let bad_alias = push_event(
            &row,
            "wrong",
            [1, 1, 2, 1, 3, 1, 0, 0],
            PeripheralPushPayload::Telemetry(TelemetryEvent::Battery(
                BatteryReading::new(50, false).unwrap(),
            )),
        );
        assert!(!monitor.apply_push_event(Some(&dashboard), |_| false, &bad_alias, 10_000));

        // Charging-only event without prior percent must not fabricate 0% or 100%.
        let charging_only = push_event(
            &row,
            "events",
            [1, 1, 2, 1, 3, 1, 0, 0],
            PeripheralPushPayload::Telemetry(TelemetryEvent::Charging { charging: true }),
        );
        assert!(!monitor.apply_push_event(Some(&dashboard), |_| false, &charging_only, 10_000));
        assert_eq!(monitor.snapshot_count(), 0);

        // Valid push battery event populates snapshot as Push source.
        let valid = push_event(
            &row,
            "events",
            [1, 1, 2, 1, 3, 1, 0, 0],
            PeripheralPushPayload::Telemetry(TelemetryEvent::Battery(
                BatteryReading::new(72, false).unwrap(),
            )),
        );
        assert!(monitor.apply_push_event(Some(&dashboard), |_| false, &valid, 10_000));
        let snap = &monitor.taskbar_snapshots()[0];
        assert_eq!(snap.percent, 72);
        assert_eq!(snap.source, BatterySource::Push);

        // Subsequent BatteryPercent, Charging, PowerSaving patch the same entry.
        assert!(monitor.apply_push_event(
            Some(&dashboard),
            |_| false,
            &push_event(
                &row,
                "events",
                [1, 1, 2, 1, 3, 1, 0, 0],
                PeripheralPushPayload::Telemetry(TelemetryEvent::BatteryPercent { percent: 75 }),
            ),
            12_000,
        ));
        assert!(monitor.apply_push_event(
            Some(&dashboard),
            |_| false,
            &push_event(
                &row,
                "events",
                [1, 1, 2, 1, 3, 1, 0, 0],
                PeripheralPushPayload::Telemetry(TelemetryEvent::Charging { charging: true }),
            ),
            13_000,
        ));
        assert!(monitor.apply_push_event(
            Some(&dashboard),
            |_| false,
            &push_event(
                &row,
                "events",
                [1, 1, 2, 1, 3, 1, 0, 0],
                PeripheralPushPayload::Telemetry(TelemetryEvent::PowerSaving { enabled: true }),
            ),
            14_000,
        ));
        let snap = &monitor.taskbar_snapshots()[0];
        assert_eq!(snap.percent, 75);
        assert!(snap.charging);
        assert!(snap.power_saving);

        // Fresh push suppresses redundant fallback poll read.
        let (samples, _) = Status::observe_filtered_table(
            &dashboard,
            |_| false,
            |_| panic!("fresh push sample must suppress fallback poll"),
            &monitor.samples,
            20_000,
        );
        assert_eq!(samples.len(), 1);

        // WirelessConnected(false) immediately evicts without fabricating 100%.
        assert!(monitor.apply_push_event(
            Some(&dashboard),
            |_| false,
            &push_event(
                &row,
                "events",
                [1, 1, 2, 1, 3, 1, 0, 0],
                PeripheralPushPayload::Telemetry(TelemetryEvent::WirelessConnected {
                    connected: false,
                    mode: None,
                }),
            ),
            21_000,
        ));
        assert!(monitor.taskbar_snapshots().is_empty());
    }

    #[test]
    fn adaptive_scheduler_switches_60s_30s_fresh_push_disabled_and_paused() {
        let mut row = direct_battery_row();
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row.clone()],
        };
        let mut monitor = Monitor::default();

        assert_eq!(
            compute_poll_schedule(
                false,
                false,
                Some(&dashboard),
                &[false],
                &monitor.samples,
                20,
                0
            ),
            PollSchedule::Disabled
        );
        assert_eq!(
            compute_poll_schedule(
                true,
                true,
                Some(&dashboard),
                &[false],
                &monitor.samples,
                20,
                0
            ),
            PollSchedule::PausedLockOrSleep
        );
        assert_eq!(
            compute_poll_schedule(
                true,
                false,
                Some(&dashboard),
                &[true],
                &monitor.samples,
                20,
                0
            ),
            PollSchedule::IdleNoEligible
        );
        assert_eq!(
            compute_poll_schedule(
                true,
                false,
                Some(&dashboard),
                &[false],
                &monitor.samples,
                20,
                0
            ),
            PollSchedule::NextDue {
                interval: NORMAL_FALLBACK_INTERVAL
            }
        );

        // Discharging above threshold -> 60s; charging or <= low threshold -> 30s.
        let (normal, status) = Status::observe_filtered_table(
            &dashboard,
            |_| false,
            |_| BatteryReading::new(60, false).ok(),
            &BTreeMap::new(),
            1_000,
        );
        monitor.finish_poll_table(monitor.revision, normal, status);
        assert_eq!(
            compute_poll_schedule(
                true,
                false,
                Some(&dashboard),
                &[false],
                &monitor.samples,
                20,
                5_000
            ),
            PollSchedule::NextDue {
                interval: NORMAL_FALLBACK_INTERVAL
            }
        );
        assert_eq!(
            compute_poll_schedule(
                true,
                false,
                Some(&dashboard),
                &[false],
                &monitor.samples,
                60,
                5_000
            ),
            PollSchedule::NextDue {
                interval: ACTIVE_FALLBACK_INTERVAL
            }
        );

        let (charging, status) = Status::observe_filtered_table(
            &dashboard,
            |_| false,
            |_| BatteryReading::new(80, true).ok(),
            &BTreeMap::new(),
            1_000,
        );
        monitor.finish_poll_table(monitor.revision, charging, status);
        assert_eq!(
            compute_poll_schedule(
                true,
                false,
                Some(&dashboard),
                &[false],
                &monitor.samples,
                20,
                5_000
            ),
            PollSchedule::NextDue {
                interval: ACTIVE_FALLBACK_INTERVAL
            }
        );

        // Fresh push sample defers fallback until PUSH_FRESHNESS_WINDOW elapses.
        let mut push_dash = dashboard;
        push_dash.devices[0].telemetry.push_report_aliases = vec!["events".into()];
        let mut push_monitor = Monitor::default();
        assert!(push_monitor.apply_push_event(
            Some(&push_dash),
            |_| false,
            &push_event(
                &push_dash.devices[0],
                "events",
                [1, 1, 2, 1, 3, 1, 0, 0],
                PeripheralPushPayload::Telemetry(TelemetryEvent::Battery(
                    BatteryReading::new(50, false).unwrap(),
                )),
            ),
            10_000,
        ));
        assert_eq!(
            compute_poll_schedule(
                true,
                false,
                Some(&push_dash),
                &[false],
                &push_monitor.samples,
                20,
                20_000
            ),
            PollSchedule::NextDue {
                interval: Duration::from_secs(170)
            }
        );
    }

    #[test]
    fn receiver_sub_devices_stay_independent_and_evict_offline_or_revoked() {
        let mut receiver = direct_battery_row();
        receiver.plugin_id = "example.receiver".into();
        receiver.telemetry.match_role = MatchRole::Receiver;
        receiver.telemetry.sub_device_probe = true;
        receiver.direct_permissions.settings.read = true;
        receiver.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let sub1 = SubDeviceDescriptor {
            slot: 1,
            logical_device: LogicalDeviceId::with_discriminator("example.receiver", "mouse-a"),
            display_name: "Mouse A".into(),
            online: true,
        };
        let sub2 = SubDeviceDescriptor {
            slot: 2,
            logical_device: LogicalDeviceId::with_discriminator("example.receiver", "kb-b"),
            display_name: "Keyboard B".into(),
            online: true,
        };
        let mut monitor = Monitor::default();
        assert!(monitor.apply_sub_device_probe(
            &receiver,
            &[sub1.clone(), sub2.clone()],
            |_| Some(DirectAuthorizationEpoch::fixture(1)),
            |desc| match desc.slot {
                1 => BatteryReading::new(64, false).ok(),
                2 => BatteryReading::new(28, true).ok(),
                _ => None,
            },
            1_000,
        ));
        assert_eq!(monitor.snapshot_count(), 2);

        // sub1 goes offline and sub2 is revoked -> both evicted immediately, never 100%.
        let mut sub1_offline = sub1.clone();
        sub1_offline.online = false;
        assert!(monitor.apply_sub_device_probe(
            &receiver,
            &[sub1_offline, sub2],
            |id| {
                (id.discriminator.as_deref() != Some("kb-b"))
                    .then(|| DirectAuthorizationEpoch::fixture(1))
            },
            |_| panic!("offline or revoked sub-device must not be read"),
            2_000,
        ));
        assert_eq!(monitor.snapshot_count(), 0);
        assert!(monitor.taskbar_snapshots().is_empty());

        // Reconcile keeps authorized receiver sub-devices until receiver epoch changes.
        assert!(monitor.apply_sub_device_probe(
            &receiver,
            &[sub1],
            |_| Some(DirectAuthorizationEpoch::fixture(1)),
            |_| BatteryReading::new(40, false).ok(),
            3_000,
        ));
        assert_eq!(monitor.snapshot_count(), 1);
        let mut changed = receiver;
        changed.connection_epoch = Some(ConnectionEpoch::fixture(99));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![changed],
        };
        assert!(monitor.reconcile(Some(&dashboard)));
        assert_eq!(monitor.snapshot_count(), 0);
    }

    #[test]
    fn dual_mode_rows_sharing_logical_device_id_dedup_preferring_fresher_charging_or_wireless() {
        let shared_id = LogicalDeviceId::new("example.dual");
        let mut usb = direct_battery_row();
        usb.plugin_id = "example.usb".into();
        usb.name = "Dual Mouse".into();
        usb.connection = Connection::Usb;
        usb.telemetry.logical_device = Some(shared_id.clone());
        usb.direct_permissions.settings.read = true;
        usb.direct_permissions.background_battery = true;
        usb.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut wireless = direct_battery_row();
        wireless.plugin_id = "example.wireless".into();
        wireless.name = "Dual Mouse".into();
        wireless.connection = Connection::Wireless24g;
        wireless.vendor_id = 0x2001;
        wireless.hid_topology = Some(HidTopologyEpoch::fixture([2, 1, 2, 1, 3, 1, 0, 0]));
        wireless.telemetry.logical_device = Some(shared_id);
        wireless.direct_permissions.settings.read = true;
        wireless.direct_permissions.background_battery = true;
        wireless.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![usb, wireless],
        };
        let (samples, _) = Status::observe_filtered_table(
            &dashboard,
            |_| false,
            |row| match row.connection {
                Connection::Usb => BatteryReading::new(50, false).ok(),
                Connection::Wireless24g => BatteryReading::new(50, false).ok(),
                _ => None,
            },
            &BTreeMap::new(),
            5_000,
        );
        // Same timestamp & charging state -> wireless wins and only one entry exists.
        assert_eq!(samples.len(), 1);
        let winner = samples.values().next().unwrap();
        assert_eq!(winner.snapshot.connection, Connection::Wireless24g);

        // When USB is charging at the same timestamp, charging wins.
        let (samples, _) = Status::observe_filtered_table(
            &dashboard,
            |_| false,
            |row| match row.connection {
                Connection::Usb => BatteryReading::new(55, true).ok(),
                Connection::Wireless24g => BatteryReading::new(55, false).ok(),
                _ => None,
            },
            &BTreeMap::new(),
            5_000,
        );
        assert_eq!(samples.len(), 1);
        let winner = samples.values().next().unwrap();
        assert!(winner.snapshot.charging);
        assert_eq!(winner.snapshot.connection, Connection::Usb);
    }

    #[test]
    fn pause_and_resume_reject_push_while_paused_and_bump_revision() {
        let mut row = direct_battery_row();
        row.telemetry.push_report_aliases = vec!["events".into()];
        row.direct_permissions.settings.read = true;
        row.direct_permissions.background_battery = true;
        row.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![row.clone()],
        };
        let mut monitor = Monitor::default();
        let rev0 = monitor.revision;
        assert!(monitor.set_system_paused(true));
        assert!(monitor.is_system_paused());
        assert_ne!(monitor.revision, rev0);
        assert!(!monitor.apply_push_event(
            Some(&dashboard),
            |_| false,
            &push_event(
                &row,
                "events",
                [1, 1, 2, 1, 3, 1, 0, 0],
                PeripheralPushPayload::Telemetry(TelemetryEvent::Battery(
                    BatteryReading::new(80, false).unwrap(),
                )),
            ),
            5_000,
        ));
        assert_eq!(monitor.snapshot_count(), 0);

        assert!(monitor.set_system_paused(false));
        assert!(!monitor.is_system_paused());
        assert!(monitor.apply_push_event(
            Some(&dashboard),
            |_| false,
            &push_event(
                &row,
                "events",
                [1, 1, 2, 1, 3, 1, 0, 0],
                PeripheralPushPayload::Telemetry(TelemetryEvent::Battery(
                    BatteryReading::new(80, false).unwrap(),
                )),
            ),
            6_000,
        ));
        assert_eq!(monitor.snapshot_count(), 1);
    }

    #[test]
    fn pause_wake_notifies_parked_and_pre_poll_waiters() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Wake;

        struct CountWaker(AtomicUsize);
        impl Wake for CountWaker {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let counter = Arc::new(CountWaker(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&counter));
        let mut cx = TaskContext::from_waker(&waker);

        let wake_signal = PauseWake::default();
        {
            let mut fut = std::pin::pin!(wake_signal.wait());
            assert_eq!(fut.as_mut().poll(&mut cx), Poll::Pending);
            wake_signal.notify();
            assert_eq!(counter.0.load(Ordering::SeqCst), 1);
            assert_eq!(fut.as_mut().poll(&mut cx), Poll::Ready(()));
        }

        // Pre-poll notification is retained until consumed or cleared.
        wake_signal.notify();
        {
            let mut fut2 = std::pin::pin!(wake_signal.wait());
            assert_eq!(fut2.as_mut().poll(&mut cx), Poll::Ready(()));
        }

        wake_signal.notify();
        wake_signal.clear();
        let mut fut3 = std::pin::pin!(wake_signal.wait());
        assert_eq!(fut3.as_mut().poll(&mut cx), Poll::Pending);
    }
}
