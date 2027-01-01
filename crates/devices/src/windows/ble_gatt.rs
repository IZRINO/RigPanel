//! Dedicated MTA WinRT worker thread for optional BLE GATT reads (feature `ble-gatt`).

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::BluetoothLEDevice;
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicsResult, GattCommunicationStatus, GattDeviceServicesResult, GattReadResult,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::GUID;
use windows_future::{AsyncOperationCompletedHandler, IAsyncOperation};
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use crate::ble_gatt::{
    BleGattError, BleLinkStateMachine, BleSupervisionTimeout, BleUuid, GattWhitelist,
    MAX_GATT_VALUE_BYTES,
};

const COMMAND_QUEUE_BOUND: usize = 8;

enum Command {
    ReadCharacteristic {
        address: u64,
        service: BleUuid,
        characteristic: BleUuid,
        reply: SyncSender<Result<Vec<u8>, BleGattError>>,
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
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), BleGattError>>(1);
        let thread = thread::Builder::new()
            .name("rigpanel-ble-gatt".into())
            .spawn(move || run_worker(whitelist, timeout, rx, ready_tx))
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
}

impl Drop for BleGattWorker {
    fn drop(&mut self) {
        let _ = self.tx.try_send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_worker(
    whitelist: GattWhitelist,
    timeout: BleSupervisionTimeout,
    rx: mpsc::Receiver<Command>,
    ready: SyncSender<Result<(), BleGattError>>,
) {
    let _mta = match MtaGuard::init() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    let _ = ready.send(Ok(()));

    while let Ok(command) = rx.recv() {
        match command {
            Command::Shutdown => break,
            Command::ReadCharacteristic {
                address,
                service,
                characteristic,
                reply,
            } => {
                let result =
                    read_characteristic_mta(&whitelist, timeout, address, service, characteristic);
                let _ = reply.send(result);
            }
        }
    }
}

fn read_characteristic_mta(
    whitelist: &GattWhitelist,
    timeout: BleSupervisionTimeout,
    address: u64,
    service_uuid: BleUuid,
    char_uuid: BleUuid,
) -> Result<Vec<u8>, BleGattError> {
    // Reject non-whitelisted UUID pairs before touching WinRT or Bluetooth.
    whitelist.check_read(service_uuid, char_uuid)?;

    let mut link = BleLinkStateMachine::new(timeout);
    let started = Instant::now();
    let deadline = started + timeout.as_duration();
    link.begin_connect(started);

    let device_op = BluetoothLEDevice::FromBluetoothAddressAsync(address).map_err(|err| {
        BleGattError::Windows {
            operation: "BluetoothLEDevice::FromBluetoothAddressAsync",
            code: err.code().0,
        }
    })?;
    let device = wait_async_operation(&device_op, deadline, "FromBluetoothAddressAsync")?;
    let _close_device = CloseOnDrop::new(|| {
        let _ = device.Close();
    });
    link.on_connected(Instant::now());

    let services_op = device
        .GetGattServicesForUuidAsync(GUID::from_u128(service_uuid.as_u128()))
        .map_err(|err| BleGattError::Windows {
            operation: "BluetoothLEDevice::GetGattServicesForUuidAsync",
            code: err.code().0,
        })?;
    let services_result: GattDeviceServicesResult =
        wait_async_operation(&services_op, deadline, "GetGattServicesForUuidAsync")?;
    if services_result.Status().ok() != Some(GattCommunicationStatus::Success) {
        let _ = link.on_link_loss_signal(Instant::now());
        return Err(BleGattError::Disconnected);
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
        .map_err(|err| BleGattError::Windows {
            operation: "GattDeviceService::GetCharacteristicsForUuidAsync",
            code: err.code().0,
        })?;
    let chars_result: GattCharacteristicsResult =
        wait_async_operation(&chars_op, deadline, "GetCharacteristicsForUuidAsync")?;
    if chars_result.Status().ok() != Some(GattCommunicationStatus::Success) {
        let _ = link.on_link_loss_signal(Instant::now());
        return Err(BleGattError::Disconnected);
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

    let read_op = characteristic
        .ReadValueAsync()
        .map_err(|err| BleGattError::Windows {
            operation: "GattCharacteristic::ReadValueAsync",
            code: err.code().0,
        })?;
    let read_result: GattReadResult = wait_async_operation(&read_op, deadline, "ReadValueAsync")?;
    if read_result.Status().ok() != Some(GattCommunicationStatus::Success) {
        let _ = link.on_link_loss_signal(Instant::now());
        return Err(BleGattError::Disconnected);
    }
    link.on_activity(Instant::now());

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
