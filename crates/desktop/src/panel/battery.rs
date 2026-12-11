use super::{Panel, TargetStateUnknown, Task};
use gpui_kit::Context;
use rigpanel_platform::{
    BatteryReading, ConnectionEpoch, Dashboard, DirectAuthorizationEpoch, HidTopologyEpoch,
    ModelRow, VerifiedAuthorizationEpoch, read_device_battery,
};
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_secs(5);
const READ_WINDOW: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Readout {
    pub(crate) device: String,
    pub(crate) percent: u8,
    pub(crate) charging: bool,
}

#[derive(Clone, Eq, PartialEq)]
enum BatteryAuthorization {
    Verified {
        revision: Option<VerifiedAuthorizationEpoch>,
    },
    Direct {
        generation: DirectAuthorizationEpoch,
        topology: Option<HidTopologyEpoch>,
    },
}

#[derive(Eq, PartialEq)]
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
    (row.battery_available && row.installed && row.control_permissions.read)
        || row.direct_battery_authorized()
}

fn authorized_target(row: &ModelRow) -> Option<(ConnectionEpoch, BatteryAuthorization)> {
    if !connected_battery(row) || row.connected_count != 1 {
        return None;
    }
    let epoch = row.connection_epoch.as_ref()?.clone();
    if row.battery_available && row.installed && row.control_permissions.read {
        return Some((
            epoch,
            BatteryAuthorization::Verified {
                revision: row.verified_authorization,
            },
        ));
    }
    if row.direct_battery_authorized() {
        return Some((
            epoch,
            BatteryAuthorization::Direct {
                generation: row.direct_authorization?,
                topology: row.hid_topology.clone(),
            },
        ));
    }
    None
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
    fn observe(
        dashboard: &Dashboard,
        mut read: impl FnMut(&ModelRow) -> Option<BatteryReading>,
    ) -> Self {
        for row in &dashboard.devices {
            if let Some((epoch, authorization)) = authorized_target(row)
                && let Some(reading) = read(row)
            {
                return Self::Available(Sample {
                    readout: Readout {
                        device: row.name.clone(),
                        percent: reading.percent(),
                        charging: reading.charging(),
                    },
                    plugin_id: row.plugin_id.clone(),
                    fingerprint: row.content_sha256.clone(),
                    epoch,
                    authorization,
                });
            }
        }
        idle_status(dashboard)
    }

    fn readout(&self) -> Option<&Readout> {
        match self {
            Self::Available(sample) => Some(&sample.readout),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Monitor {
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
        if self.status == status {
            return false;
        }
        self.status = status;
        true
    }

    fn reconcile(&mut self, dashboard: Option<&Dashboard>) -> bool {
        let Some(dashboard) = dashboard else {
            return self.replace_status(Status::DiscoveryUnavailable);
        };
        if let Status::Available(sample) = &self.status
            && dashboard.devices.iter().any(|row| sample.is_current(row))
        {
            return false;
        }
        self.replace_status(idle_status(dashboard))
    }

    fn dashboard_changed(&mut self, dashboard: Option<&Dashboard>) -> bool {
        self.advance_revision();
        self.reconcile(dashboard)
    }

    fn permission_changed(&mut self, id: &str, fingerprint: Option<&str>, read: bool) -> bool {
        self.advance_revision();
        if !read
            && let Status::Available(sample) = &self.status
            && sample.is_from(id, fingerprint)
        {
            return self.replace_status(Status::NeedsAuthorization);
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
        if let Status::Available(sample) = &self.status
            && dashboard.devices.iter().any(|row| {
                target.affects(row) && sample.is_from(&row.plugin_id, row.content_sha256.as_deref())
            })
        {
            return self.replace_status(Status::AwaitingReading);
        }
        false
    }

    fn readout_for(&self, row: &ModelRow) -> Option<&Readout> {
        match &self.status {
            Status::Available(sample) if sample.is_current(row) => Some(&sample.readout),
            _ => None,
        }
    }

    fn finish_poll(&mut self, revision: u64, status: Status) -> bool {
        self.revision == revision && self.replace_status(status)
    }
}

fn poll(dashboard: &Dashboard) -> Status {
    let deadline = Instant::now() + READ_WINDOW;
    Status::observe(dashboard, |row| {
        if Instant::now() >= deadline {
            return None;
        }
        read_device_battery(row).ok()
    })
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
        if self.app_settings().show_battery_in_taskbar && self.battery.dashboard_changed(dashboard)
        {
            self.publish_battery(cx);
        }
    }

    pub(super) fn battery_permission_changed(
        &mut self,
        id: &str,
        fingerprint: Option<&str>,
        read: bool,
        cx: &mut Context<Self>,
    ) {
        if self.app_settings().show_battery_in_taskbar
            && self.battery.permission_changed(id, fingerprint, read)
        {
            self.publish_battery(cx);
        }
    }

    pub(super) fn battery_catalog_changed(&mut self) {
        if self.app_settings().show_battery_in_taskbar {
            self.battery.advance_revision();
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
            let status = self
                .dashboard
                .as_ref()
                .map_or_else(Status::default, |dashboard| {
                    Status::observe(dashboard, |row| {
                        let reading = self.telemetry.get(&row.plugin_id)?.battery?;
                        BatteryReading::new(reading.percent, reading.charging).ok()
                    })
                });
            if self.battery.replace_status(status) {
                self.publish_battery(cx);
            }
            return;
        }
        if self.battery.task.is_none() {
            let executor = cx.background_executor().clone();
            self.battery.task = Some(cx.spawn(async move |view, cx| {
                loop {
                    let Ok(revision) = view.update(cx, |view, _| view.battery.revision) else {
                        break;
                    };
                    let dashboard = executor
                        .spawn(async { rigpanel_platform::refresh().ok() })
                        .await;
                    let Ok(current) = view.update(cx, |view, cx| {
                        if view.battery.revision != revision {
                            return false;
                        }
                        if view.battery.reconcile(dashboard.as_ref()) {
                            view.publish_battery(cx);
                        }
                        true
                    }) else {
                        break;
                    };
                    if !current {
                        continue;
                    }
                    if let Some(dashboard) = dashboard
                        && dashboard
                            .devices
                            .iter()
                            .any(|row| authorized_target(row).is_some())
                    {
                        let status = executor.spawn(async move { poll(&dashboard) }).await;
                        let Ok(current) = view.update(cx, |view, cx| {
                            if view.battery.finish_poll(revision, status) {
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
                    executor.timer(POLL_INTERVAL).await;
                }
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::smoke::model;
    use super::*;
    use rigpanel_platform::{DeviceCategory, PowerSource};

    #[test]
    fn displays_only_a_current_authorized_battery_sample() {
        let mut dashboard = Dashboard {
            connected_models: Vec::new(),
            devices: vec![
                model(
                    "fixture.wired",
                    "Wired",
                    DeviceCategory::Mouse,
                    PowerSource::WiredOnly,
                    1,
                    true,
                ),
                model(
                    "fixture.wireless",
                    "Wireless",
                    DeviceCategory::Mouse,
                    PowerSource::Battery,
                    1,
                    true,
                ),
            ],
        };
        // A wired device cannot contribute even if its adapter reports support.
        dashboard.devices[0].battery_available = true;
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
        dashboard.devices[1].control_permissions.read = false;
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
        Dashboard {
            connected_models: Vec::new(),
            devices: vec![model(
                "fixture.wireless",
                "Wireless",
                DeviceCategory::Mouse,
                PowerSource::Battery,
                1,
                true,
            )],
        }
    }

    fn sample(dashboard: &Dashboard) -> Status {
        Status::observe(dashboard, |_| BatteryReading::new(74, false).ok())
    }

    #[test]
    fn dashboard_changes_clear_the_sample_and_discard_an_older_poll() {
        let changes: [fn(&mut ModelRow); 6] = [
            |row| row.control_permissions.read = false,
            |row| row.installed = false,
            |row| row.connected = false,
            |row| row.connection_epoch = None,
            |row| row.connected_count = 2,
            |row| row.content_sha256 = Some("replacement".into()),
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
    fn permission_event_invalidates_a_poll_before_the_dashboard_refreshes() {
        let mut dashboard = battery_dashboard();
        dashboard.devices[0].content_sha256 = Some("current".into());
        let mut monitor = Monitor::default();
        assert!(monitor.finish_poll(monitor.revision, sample(&dashboard)));
        assert!(!monitor.permission_changed("fixture.wireless", Some("older"), false));
        assert!(monitor.status.readout().is_some());
        let revision = monitor.revision;

        assert!(monitor.permission_changed("fixture.wireless", Some("current"), false));
        assert!(matches!(monitor.status, Status::NeedsAuthorization));
        assert!(!monitor.finish_poll(revision, sample(&dashboard)));

        let revision = monitor.revision;
        assert!(!monitor.permission_changed("fixture.wireless", Some("current"), false));
        assert!(!monitor.finish_poll(revision, sample(&dashboard)));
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
        row.battery_available = false;
        row.control_permissions.read = false;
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
}
