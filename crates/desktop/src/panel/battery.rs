use super::{Panel, Task};
use gpui_kit::Context;
use rigpanel_platform::{
    BatteryReading, ConnectionEpoch, Dashboard, ModelRow, PowerSource, read_device_battery,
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

#[derive(Eq, PartialEq)]
pub(super) struct Sample {
    pub(super) readout: Readout,
    plugin_id: String,
    fingerprint: Option<String>,
    epoch: ConnectionEpoch,
}

impl Sample {
    fn is_from(&self, id: &str, fingerprint: Option<&str>) -> bool {
        self.plugin_id == id && self.fingerprint.as_deref() == fingerprint
    }

    fn is_current(&self, row: &ModelRow) -> bool {
        self.is_from(&row.plugin_id, row.content_sha256.as_deref())
            && target_epoch(row) == Some(&self.epoch)
    }
}

#[derive(Default, Eq, PartialEq)]
pub(super) enum Status {
    #[default]
    NoSupportedDevice,
    DiscoveryUnavailable,
    AwaitingReading,
    Available(Sample),
}

fn connected_battery(row: &ModelRow) -> bool {
    row.connected && row.power_source == PowerSource::Battery && row.battery_available
}

fn target_epoch(row: &ModelRow) -> Option<&ConnectionEpoch> {
    if connected_battery(row)
        && row.installed
        && row.control_permissions.read
        && row.connected_count == 1
    {
        row.connection_epoch.as_ref()
    } else {
        None
    }
}

impl Status {
    fn observe(
        dashboard: &Dashboard,
        mut read: impl FnMut(&ModelRow) -> Option<BatteryReading>,
    ) -> Self {
        let mut status = Self::NoSupportedDevice;
        for row in &dashboard.devices {
            if !connected_battery(row) {
                continue;
            }
            status = Self::AwaitingReading;
            if let Some(epoch) = target_epoch(row)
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
                    epoch: epoch.clone(),
                });
            }
        }
        status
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
        self.replace_status(if dashboard.devices.iter().any(connected_battery) {
            Status::AwaitingReading
        } else {
            Status::NoSupportedDevice
        })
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
            return self.replace_status(Status::AwaitingReading);
        }
        false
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
                            .any(|row| target_epoch(row).is_some())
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
    use rigpanel_platform::DeviceCategory;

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
            Status::AwaitingReading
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
        assert!(matches!(monitor.status, Status::AwaitingReading));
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
}
