use super::{Panel, Task};
use gpui_kit::Context;
use rigpanel_platform::{BatteryReading, Dashboard, ModelRow, PowerSource, read_device_battery};
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_secs(5);
const READ_WINDOW: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Readout {
    pub(crate) device: String,
    pub(crate) percent: u8,
    pub(crate) charging: bool,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(super) enum Status {
    #[default]
    NoSupportedDevice,
    AwaitingReading,
    Available(Readout),
}

impl Status {
    fn observe(
        dashboard: &Dashboard,
        mut read: impl FnMut(&ModelRow) -> Option<BatteryReading>,
    ) -> Self {
        let mut status = Self::NoSupportedDevice;
        for row in &dashboard.devices {
            if !row.connected || row.power_source != PowerSource::Battery || !row.battery_available
            {
                continue;
            }
            status = Self::AwaitingReading;
            if row.installed
                && row.control_permissions.read
                && row.connected_count == 1
                && row.connection_epoch.is_some()
                && let Some(reading) = read(row)
            {
                return Self::Available(Readout {
                    device: row.name.clone(),
                    percent: reading.percent(),
                    charging: reading.charging(),
                });
            }
        }
        status
    }

    fn readout(&self) -> Option<&Readout> {
        match self {
            Self::Available(readout) => Some(readout),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Monitor {
    status: Status,
    task: Option<Task<()>>,
}

fn poll() -> Status {
    let Ok(dashboard) = rigpanel_platform::refresh() else {
        return Status::AwaitingReading;
    };
    let deadline = Instant::now() + READ_WINDOW;
    Status::observe(&dashboard, |row| {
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

    fn publish_battery(&mut self, status: Status, cx: &mut Context<Self>) {
        self.set_tray_battery(status.readout());
        if self.battery.status != status {
            self.battery.status = status;
            cx.notify();
        }
    }

    pub(super) fn sync_tray_battery(&mut self, cx: &mut Context<Self>) {
        if !self.app_settings().show_battery_in_taskbar {
            self.battery.task = None;
            self.publish_battery(Status::NoSupportedDevice, cx);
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
            self.publish_battery(status, cx);
            return;
        }
        if self.battery.task.is_none() {
            let executor = cx.background_executor().clone();
            self.battery.task = Some(cx.spawn(async move |view, cx| {
                loop {
                    let status = executor.spawn(async { poll() }).await;
                    if view
                        .update(cx, |view, cx| view.publish_battery(status, cx))
                        .is_err()
                    {
                        break;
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
                observed,
                Status::Available(Readout {
                    device: "Wireless".into(),
                    percent,
                    charging
                })
            );
        }
        assert_eq!(
            Status::observe(&dashboard, |_| BatteryReading::new(101, false).ok()),
            Status::AwaitingReading
        );
        dashboard.devices[1].connected_count = 2;
        let no_read = |_| panic!("no access to ambiguous, unconfirmed or revoked devices");
        assert_eq!(
            Status::observe(&dashboard, no_read),
            Status::AwaitingReading
        );
        dashboard.devices[1].connected_count = 1;
        let epoch = dashboard.devices[1].connection_epoch.take();
        assert_eq!(
            Status::observe(&dashboard, no_read),
            Status::AwaitingReading
        );
        dashboard.devices[1].connection_epoch = epoch;
        dashboard.devices[1].control_permissions.read = false;
        assert_eq!(
            Status::observe(&dashboard, no_read),
            Status::AwaitingReading
        );
        dashboard.devices[1].connected = false;
        assert_eq!(
            Status::observe(&dashboard, no_read),
            Status::NoSupportedDevice
        );
    }
}
