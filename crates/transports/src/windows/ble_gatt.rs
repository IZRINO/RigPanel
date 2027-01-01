//! Dedicated MTA WinRT worker thread for optional BLE GATT reads (feature `ble-gatt`).
//!
//! Maintains a persistent per-address [`BleLinkStateMachine`] table across calls
//! and advances supervision-timeout deadlines with zero polling via `recv_timeout`.

use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicsResult, GattCommunicationStatus, GattDeviceServicesResult, GattReadResult,
};
use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothLEDevice};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{GUID, IInspectable};
use windows_future::{AsyncOperationCompletedHandler, IAsyncOperation};
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use crate::ble_gatt::{
    BleGattError, BleLinkState, BleLinkStateMachine, BleSupervisionTimeout, BleUuid, GattWhitelist,
    MAX_GATT_VALUE_BYTES,
};

const COMMAND_QUEUE_BOUND: usize = 16;

enum Command {
    ReadCharacteristic {
        address: u64,
        service: BleUuid,
        characteristic: BleUuid,
        reply: SyncSender<Result<Vec<u8>, BleGattError>>,
    },
    QueryState {
        address: u64,
        reply: SyncSender<BleLinkState>,
    },
    LinkLossSignal {
        address: u64,
        at: Instant,
    },
    Disconnect {
        address: u64,
        reply: SyncSender<()>,
    },
    Shutdown,
}

struct MtaGuard {
    ro_uninit: bool,
    com_uninit: bool,
}

impl MtaGuard {
    fn init() -> Result<Self, BleGattError> {
        // Prefer RoInitialize(RO_INIT_MULTITHREADED), which also initializes COM MTA.
        // Fall back cleanly if the apartment was already initialized or requires COM MTA.
        // SAFETY: per-thread WinRT/COM initialization with no external pointers.
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self {
                ro_uninit: true,
                com_uninit: false,
            }),
            Err(ro_err) => {
                // SAFETY: explicit COM MTA fallback as required by transport contract.
                let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                if hr.is_ok() {
                    Ok(Self {
                        ro_uninit: false,
                        com_uninit: true,
                    })
                } else {
                    Err(BleGattError::Windows {
                        operation: "RoInitialize(RO_INIT_MULTITHREADED)",
                        code: ro_err.code().0,
                    })
                }
            }
        }
    }
}

impl Drop for MtaGuard {
    fn drop(&mut self) {
        // SAFETY: balances initialization performed in `MtaGuard::init` on this thread.
        unsafe {
            if self.ro_uninit {
                RoUninitialize();
            } else if self.com_uninit {
                CoUninitialize();
            }
        }
    }
}

pub(crate) struct BleGattWorker {
    tx: SyncSender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl BleGattWorker {
    pub(crate) fn start(
        whitelist: GattWhitelist,
        timeout: BleSupervisionTimeout,
    ) -> Result<Self, BleGattError> {
        let (tx, rx) = mpsc::sync_channel::<Command>(COMMAND_QUEUE_BOUND);
        let notify_tx = tx.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), BleGattError>>(1);
        let thread = thread::Builder::new()
            .name("rigpanel-ble-gatt".into())
            .spawn(move || {
                let _mta = match MtaGuard::init() {
                    Ok(guard) => guard,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                run_worker_loop(
                    &whitelist,
                    timeout,
                    &rx,
                    |whitelist, link, address, service, characteristic| {
                        read_characteristic_mta(
                            whitelist,
                            link,
                            address,
                            service,
                            characteristic,
                            &notify_tx,
                        )
                    },
                );
            })
            .map_err(|_| BleGattError::WorkerStopped)?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(BleGattError::WorkerStopped)
            }
        }
    }

    pub(crate) fn read_characteristic(
        &self,
        address: u64,
        service: BleUuid,
        characteristic: BleUuid,
    ) -> Result<Vec<u8>, BleGattError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(Command::ReadCharacteristic {
                address,
                service,
                characteristic,
                reply: reply_tx,
            })
            .map_err(|_| BleGattError::WorkerStopped)?;
        reply_rx.recv().map_err(|_| BleGattError::WorkerStopped)?
    }

    pub(crate) fn connection_state(&self, address: u64) -> Result<BleLinkState, BleGattError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(Command::QueryState {
                address,
                reply: reply_tx,
            })
            .map_err(|_| BleGattError::WorkerStopped)?;
        reply_rx.recv().map_err(|_| BleGattError::WorkerStopped)
    }

    pub(crate) fn disconnect(&self, address: u64) -> Result<(), BleGattError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(Command::Disconnect {
                address,
                reply: reply_tx,
            })
            .map_err(|_| BleGattError::WorkerStopped)?;
        reply_rx.recv().map_err(|_| BleGattError::WorkerStopped)
    }
}

impl Drop for BleGattWorker {
    fn drop(&mut self) {
        let _ = self.tx.try_send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn next_supervision_deadline(links: &HashMap<u64, BleLinkStateMachine>) -> Option<Instant> {
    links
        .values()
        .filter_map(BleLinkStateMachine::next_deadline)
        .min()
}

fn poll_all_deadlines(links: &mut HashMap<u64, BleLinkStateMachine>, now: Instant) {
    for link in links.values_mut() {
        let _ = link.poll_deadline(now);
    }
}

fn run_worker_loop<F>(
    whitelist: &GattWhitelist,
    timeout: BleSupervisionTimeout,
    rx: &mpsc::Receiver<Command>,
    mut read_fn: F,
) where
    F: FnMut(
        &GattWhitelist,
        &mut BleLinkStateMachine,
        u64,
        BleUuid,
        BleUuid,
    ) -> Result<Vec<u8>, BleGattError>,
{
    let mut links: HashMap<u64, BleLinkStateMachine> = HashMap::new();

    loop {
        let command = match next_supervision_deadline(&links) {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(wait) {
                    Ok(cmd) => cmd,
                    Err(RecvTimeoutError::Timeout) => {
                        poll_all_deadlines(&mut links, Instant::now());
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            },
        };

        let now = Instant::now();
        poll_all_deadlines(&mut links, now);

        match command {
            Command::Shutdown => break,
            Command::ReadCharacteristic {
                address,
                service,
                characteristic,
                reply,
            } => {
                // Reject non-whitelisted UUID pairs before touching WinRT or link state.
                if let Err(err) = whitelist.check_read(service, characteristic) {
                    let _ = reply.send(Err(err));
                    continue;
                }
                let link = links
                    .entry(address)
                    .or_insert_with(|| BleLinkStateMachine::new(timeout));
                let result = read_fn(whitelist, link, address, service, characteristic);
                poll_all_deadlines(&mut links, Instant::now());
                let _ = reply.send(result);
            }
            Command::QueryState { address, reply } => {
                let state = links
                    .get(&address)
                    .map_or(BleLinkState::Disconnected, BleLinkStateMachine::state);
                let _ = reply.send(state);
            }
            Command::LinkLossSignal { address, at } => {
                if let Some(link) = links.get_mut(&address) {
                    let _ = link.on_link_loss_signal(at);
                    let _ = link.poll_deadline(Instant::now());
                }
            }
            Command::Disconnect { address, reply } => {
                if let Some(link) = links.get_mut(&address) {
                    let _ = link.disconnect();
                }
                let _ = reply.send(());
            }
        }
    }
}

fn record_link_loss(link: &mut BleLinkStateMachine, now: Instant) -> BleGattError {
    let _ = link.on_link_loss_signal(now);
    let _ = link.poll_deadline(now);
    match link.state() {
        BleLinkState::SupervisionLost { .. } => BleGattError::SupervisionLost,
        _ => BleGattError::Disconnected,
    }
}

fn read_characteristic_mta(
    _whitelist: &GattWhitelist,
    link: &mut BleLinkStateMachine,
    address: u64,
    service_uuid: BleUuid,
    char_uuid: BleUuid,
    notify_tx: &SyncSender<Command>,
) -> Result<Vec<u8>, BleGattError> {
    let started = Instant::now();
    let deadline = started + link.timeout().as_duration();
    // Preserve an active SupervisionLost window across retries so repeated
    // failures never extend the original supervision deadline.
    if matches!(
        link.state(),
        BleLinkState::Disconnected | BleLinkState::DisconnectedTimedOut { .. }
    ) {
        let _ = link.begin_connect(started);
    }

    let device_op = BluetoothLEDevice::FromBluetoothAddressAsync(address).map_err(|err| {
        if matches!(link.state(), BleLinkState::SupervisionLost { .. }) {
            return record_link_loss(link, Instant::now());
        }
        BleGattError::Windows {
            operation: "BluetoothLEDevice::FromBluetoothAddressAsync",
            code: err.code().0,
        }
    })?;
    let device = match wait_async_operation(&device_op, deadline, "FromBluetoothAddressAsync") {
        Ok(device) => device,
        Err(err) => {
            if matches!(link.state(), BleLinkState::SupervisionLost { .. }) {
                return Err(record_link_loss(link, Instant::now()));
            }
            return Err(err);
        }
    };
    let _close_device = CloseOnDrop::new(|| {
        let _ = device.Close();
    });

    let link_lost = Arc::new(AtomicBool::new(false));
    let cb_lost = Arc::clone(&link_lost);
    let cb_tx = notify_tx.clone();
    let status_handler =
        TypedEventHandler::<BluetoothLEDevice, IInspectable>::new(move |sender, _args| {
            let disconnected = sender
                .as_ref()
                .and_then(|dev| dev.ConnectionStatus().ok())
                .is_some_and(|status| status == BluetoothConnectionStatus::Disconnected);
            if disconnected {
                cb_lost.store(true, Ordering::Release);
                let _ = cb_tx.try_send(Command::LinkLossSignal {
                    address,
                    at: Instant::now(),
                });
            }
            Ok(())
        });
    let status_token = device.ConnectionStatusChanged(&status_handler).ok();
    let _remove_status = CloseOnDrop::new(|| {
        if let Some(token) = status_token {
            let _ = device.RemoveConnectionStatusChanged(token);
        }
    });

    if matches!(link.state(), BleLinkState::Connecting { .. }) {
        let _ = link.on_connected(Instant::now());
    }

    let services_op = device
        .GetGattServicesForUuidAsync(GUID::from_u128(service_uuid.as_u128()))
        .map_err(|err| {
            if link_lost.load(Ordering::Acquire) {
                return record_link_loss(link, Instant::now());
            }
            BleGattError::Windows {
                operation: "BluetoothLEDevice::GetGattServicesForUuidAsync",
                code: err.code().0,
            }
        })?;
    let services_result: GattDeviceServicesResult =
        match wait_async_operation(&services_op, deadline, "GetGattServicesForUuidAsync") {
            Ok(res) => res,
            Err(BleGattError::Disconnected) => return Err(record_link_loss(link, Instant::now())),
            Err(err) if link_lost.load(Ordering::Acquire) => {
                let _ = err;
                return Err(record_link_loss(link, Instant::now()));
            }
            Err(err) => return Err(err),
        };
    if link_lost.load(Ordering::Acquire)
        || services_result.Status().ok() != Some(GattCommunicationStatus::Success)
    {
        return Err(record_link_loss(link, Instant::now()));
    }
    let services = services_result
        .Services()
        .map_err(|err| BleGattError::Windows {
            operation: "GattDeviceServicesResult::Services",
            code: err.code().0,
        })?;
    let service = services.GetAt(0).map_err(|_| BleGattError::NotFound)?;
    let _close_service = CloseOnDrop::new(|| {
        let _ = service.Close();
    });

    let chars_op = service
        .GetCharacteristicsForUuidAsync(GUID::from_u128(char_uuid.as_u128()))
        .map_err(|err| {
            if link_lost.load(Ordering::Acquire) {
                return record_link_loss(link, Instant::now());
            }
            BleGattError::Windows {
                operation: "GattDeviceService::GetCharacteristicsForUuidAsync",
                code: err.code().0,
            }
        })?;
    let chars_result: GattCharacteristicsResult =
        match wait_async_operation(&chars_op, deadline, "GetCharacteristicsForUuidAsync") {
            Ok(res) => res,
            Err(BleGattError::Disconnected) => return Err(record_link_loss(link, Instant::now())),
            Err(err) if link_lost.load(Ordering::Acquire) => {
                let _ = err;
                return Err(record_link_loss(link, Instant::now()));
            }
            Err(err) => return Err(err),
        };
    if link_lost.load(Ordering::Acquire)
        || chars_result.Status().ok() != Some(GattCommunicationStatus::Success)
    {
        return Err(record_link_loss(link, Instant::now()));
    }
    let characteristics = chars_result
        .Characteristics()
        .map_err(|err| BleGattError::Windows {
            operation: "GattCharacteristicsResult::Characteristics",
            code: err.code().0,
        })?;
    let characteristic = characteristics
        .GetAt(0)
        .map_err(|_| BleGattError::NotFound)?;

    let read_op = characteristic.ReadValueAsync().map_err(|err| {
        if link_lost.load(Ordering::Acquire) {
            return record_link_loss(link, Instant::now());
        }
        BleGattError::Windows {
            operation: "GattCharacteristic::ReadValueAsync",
            code: err.code().0,
        }
    })?;
    let read_result: GattReadResult =
        match wait_async_operation(&read_op, deadline, "ReadValueAsync") {
            Ok(res) => res,
            Err(BleGattError::Disconnected) => return Err(record_link_loss(link, Instant::now())),
            Err(err) if link_lost.load(Ordering::Acquire) => {
                let _ = err;
                return Err(record_link_loss(link, Instant::now()));
            }
            Err(err) => return Err(err),
        };
    if link_lost.load(Ordering::Acquire)
        || read_result.Status().ok() != Some(GattCommunicationStatus::Success)
    {
        return Err(record_link_loss(link, Instant::now()));
    }
    // Successful GATT read refreshes Connected or recovers SupervisionLost -> Connected.
    let _ = link.on_activity(Instant::now());

    let buffer = read_result.Value().map_err(|err| BleGattError::Windows {
        operation: "GattReadResult::Value",
        code: err.code().0,
    })?;
    let reader = DataReader::FromBuffer(&buffer).map_err(|err| BleGattError::Windows {
        operation: "DataReader::FromBuffer",
        code: err.code().0,
    })?;
    let len = reader
        .UnconsumedBufferLength()
        .map_err(|err| BleGattError::Windows {
            operation: "DataReader::UnconsumedBufferLength",
            code: err.code().0,
        })? as usize;
    if len > MAX_GATT_VALUE_BYTES {
        return Err(BleGattError::PayloadTooLarge {
            len,
            max: MAX_GATT_VALUE_BYTES,
        });
    }
    let mut bytes = vec![0u8; len];
    if len > 0 {
        reader
            .ReadBytes(&mut bytes)
            .map_err(|err| BleGattError::Windows {
                operation: "DataReader::ReadBytes",
                code: err.code().0,
            })?;
    }
    Ok(bytes)
}

fn wait_async_operation<T>(
    op: &IAsyncOperation<T>,
    deadline: Instant,
    operation: &'static str,
) -> Result<T, BleGattError>
where
    T: windows::core::RuntimeType + 'static,
{
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        let _ = op.Cancel();
        return Err(BleGattError::Timeout);
    }
    // SAFETY: unnamed manual-reset event owned by this stack frame.
    let raw_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if raw_event.is_null() {
        return Err(BleGattError::Windows {
            operation: "CreateEventW",
            code: 0,
        });
    }
    // SAFETY: CreateEventW succeeded and transferred handle ownership.
    let event = Arc::new(unsafe { OwnedHandle::from_raw_handle(raw_event) });
    let callback_event = Arc::clone(&event);
    let handler = AsyncOperationCompletedHandler::new(move |_info, _status| {
        // SAFETY: `callback_event` holds an Arc<OwnedHandle>, so the handle stays
        // alive even if the wait times out while this callback is in flight.
        unsafe {
            let _ = SetEvent(callback_event.as_raw_handle());
        }
        Ok(())
    });
    op.SetCompleted(&handler)
        .map_err(|err| BleGattError::Windows {
            operation,
            code: err.code().0,
        })?;
    let timeout_ms = remaining
        .min(Duration::from_secs(20))
        .as_millis()
        .min(u32::MAX as u128) as u32;
    // SAFETY: `event` is owned and valid for the duration of the wait.
    let wait = unsafe { WaitForSingleObject(event.as_raw_handle(), timeout_ms) };
    match wait {
        WAIT_OBJECT_0 => op.GetResults().map_err(|err| BleGattError::Windows {
            operation,
            code: err.code().0,
        }),
        WAIT_TIMEOUT => {
            let _ = op.Cancel();
            // Clear completion handler reference before dropping `event` to avoid late SetEvent.
            let _ = op.SetCompleted(None::<&AsyncOperationCompletedHandler<T>>);
            Err(BleGattError::Timeout)
        }
        _ => {
            let _ = op.Cancel();
            let _ = op.SetCompleted(None::<&AsyncOperationCompletedHandler<T>>);
            Err(BleGattError::Disconnected)
        }
    }
}

struct CloseOnDrop<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> CloseOnDrop<F> {
    fn new(f: F) -> Self {
        Self(Some(f))
    }
}

impl<F: FnOnce()> Drop for CloseOnDrop<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ble_gatt::{BATTERY_LEVEL_CHARACTERISTIC_UUID, BATTERY_SERVICE_UUID};
    use std::sync::atomic::AtomicUsize;

    fn query_state(tx: &SyncSender<Command>, address: u64) -> BleLinkState {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(Command::QueryState {
            address,
            reply: reply_tx,
        })
        .unwrap();
        reply_rx.recv().unwrap()
    }

    fn read_char(tx: &SyncSender<Command>, address: u64) -> Result<Vec<u8>, BleGattError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(Command::ReadCharacteristic {
            address,
            service: BATTERY_SERVICE_UUID,
            characteristic: BATTERY_LEVEL_CHARACTERISTIC_UUID,
            reply: reply_tx,
        })
        .unwrap();
        reply_rx.recv().unwrap()
    }

    #[test]
    fn worker_persists_link_state_recovers_and_times_out_via_recv_timeout() {
        let whitelist = GattWhitelist::standard_readonly();
        let timeout = BleSupervisionTimeout::from_raw_for_test(Duration::from_millis(80));
        let (tx, rx) = mpsc::sync_channel::<Command>(COMMAND_QUEUE_BOUND);
        let step = Arc::new(AtomicUsize::new(0));
        let step_worker = Arc::clone(&step);

        let worker = thread::spawn(move || {
            run_worker_loop(&whitelist, timeout, &rx, move |_wl, link, _addr, _s, _c| {
                let n = step_worker.fetch_add(1, Ordering::AcqRel);
                let now = Instant::now();
                match n {
                    // 1st read succeeds -> Connected
                    0 => {
                        let _ = link.begin_connect(now);
                        let _ = link.on_connected(now);
                        let _ = link.on_activity(now);
                        Ok(vec![88])
                    }
                    // 2nd read hits link-loss -> persistent SupervisionLost (NOT immediate Disconnected)
                    1 => Err(record_link_loss(link, now)),
                    // 3rd read succeeds inside grace window -> recovers to Connected
                    2 => {
                        let _ = link.on_activity(now);
                        Ok(vec![87])
                    }
                    // 4th read hits link-loss again and stays silent until recv_timeout expires
                    _ => Err(record_link_loss(link, now)),
                }
            });
        });

        let addr = 0x1122_3344_5566;
        assert_eq!(query_state(&tx, addr), BleLinkState::Disconnected);

        assert_eq!(read_char(&tx, addr), Ok(vec![88]));
        assert!(matches!(
            query_state(&tx, addr),
            BleLinkState::Connected { .. }
        ));

        // Failure transitions to SupervisionLost and persists across subsequent calls.
        assert_eq!(read_char(&tx, addr), Err(BleGattError::SupervisionLost));
        assert!(matches!(
            query_state(&tx, addr),
            BleLinkState::SupervisionLost { .. }
        ));

        // Recovery inside the grace window restores Connected.
        assert_eq!(read_char(&tx, addr), Ok(vec![87]));
        assert!(matches!(
            query_state(&tx, addr),
            BleLinkState::Connected { .. }
        ));

        // Unrecovered SupervisionLost expires strictly via recv_timeout (no caller polling).
        assert_eq!(read_char(&tx, addr), Err(BleGattError::SupervisionLost));
        thread::sleep(Duration::from_millis(160));
        let query_at = Instant::now();
        match query_state(&tx, addr) {
            BleLinkState::DisconnectedTimedOut { timed_out_at } => {
                assert!(
                    timed_out_at < query_at - Duration::from_millis(30),
                    "expected recv_timeout wakeup before query_state poll"
                );
            }
            other => panic!("expected DisconnectedTimedOut, got {other:?}"),
        }

        // Non-whitelisted UUID is rejected before touching link state.
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let vendor = BleUuid::from_u128(0xdeadbeef_0000_1000_8000_00805f9b34fb);
        tx.send(Command::ReadCharacteristic {
            address: 0x99,
            service: vendor,
            characteristic: vendor,
            reply: reply_tx,
        })
        .unwrap();
        assert!(matches!(
            reply_rx.recv().unwrap(),
            Err(BleGattError::UuidNotWhitelisted { .. })
        ));
        assert_eq!(query_state(&tx, 0x99), BleLinkState::Disconnected);

        tx.send(Command::Shutdown).unwrap();
        worker.join().unwrap();
    }
}
