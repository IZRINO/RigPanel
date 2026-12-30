use std::collections::BTreeMap;
use std::mem::{offset_of, size_of, size_of_val};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DRP_HARDWAREID, CM_Get_DevNode_PropertyW, CM_Get_DevNode_Registry_PropertyW,
    CM_Get_DevNode_Status, CM_Get_Device_Interface_PropertyW, CM_Get_Parent, CM_Locate_DevNodeW,
    CM_MapCrToWin32Err, CR_NO_SUCH_DEVINST, CR_SUCCESS, DN_STARTED, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SetupDiEnumDeviceInterfaces,
    SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_REPORT_TYPE, HIDP_STATUS_SUCCESS,
    HIDP_VALUE_CAPS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid,
    HidD_GetPreparsedData, HidP_GetButtonCaps, HidP_GetCaps, HidP_GetValueCaps, HidP_Input,
    HidP_Output, PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_InstanceId, DEVPKEY_Device_LastArrivalDate, DEVPROP_TYPE_FILETIME,
    DEVPROP_TYPE_STRING,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_DEV_NOT_EXIST, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND,
    ERROR_GEN_FAILURE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING,
    ERROR_NO_MORE_ITEMS, ERROR_NO_SUCH_DEVICE, ERROR_NO_SUCH_DEVICE_INTERFACE,
    ERROR_NO_SUCH_DEVINST, ERROR_OPERATION_ABORTED, GENERIC_READ, GENERIC_WRITE, GetLastError,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
    WriteFile,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows_sys::Win32::System::Power::{
    CallNtPowerInformation, LastSleepTime, LastWakeTime, POWER_INFORMATION_LEVEL,
};
use windows_sys::Win32::System::Registry::REG_MULTI_SZ;
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::core::{BOOL, GUID};

use super::{DeviceSet, parent, scan_usb};
use crate::hid::unique_collection;
use crate::{DiscoveryError, HidCollection, HidQueryError, HidQueryResults, Inventory, UsbId};

mod metadata;
pub(crate) use metadata::list_hid_collections;

mod direct;
pub(crate) use direct::{
    DirectHidCollectionSet, DirectHidEventReader, DirectHidSession, HidEventStopHandle,
    open_direct_hid, open_direct_hid_event_reader, open_direct_hid_matcher, open_direct_hid_set,
};

mod topology;
pub(crate) use topology::hid_collection_topologies;

#[cfg(test)]
mod probe;

const SINGLE_DEVICE_BUDGET: Duration = Duration::from_millis(650);
const MAX_INTERFACE_PATH_BYTES: u32 = 65_536;
const MAX_QUEUED_INPUT_REPORTS: usize = 32;

pub(crate) fn query_hid(
    model: UsbId,
    collection: HidCollection,
    request: &[u8],
    accepts_response: impl Fn(&[u8]) -> bool,
    max_devices: usize,
    timeout: Duration,
) -> Result<HidQueryResults, HidQueryError> {
    let now = Instant::now();
    let deadline = now.checked_add(timeout).ok_or(HidQueryError::Timeout)?;
    let output = output_report(collection, request)?;
    check_deadline(deadline)?;

    let inventory = scan_usb(&[model]).map_err(discovery_error)?;
    let total_devices = inventory.physical.values().flatten().count();
    let owners: BTreeMap<_, _> = inventory
        .physical
        .iter()
        .filter_map(|(&node, device)| device.as_ref().map(|_| node))
        .take(max_devices)
        .map(|node| (node, check_deadline(deadline).and_then(|()| arrival(node))))
        .collect();

    let mut paths = if owners.values().any(Result::is_ok) {
        collection_paths(&inventory, &owners, model, collection, deadline)?
    } else {
        BTreeMap::new()
    };
    let devices = owners
        .into_iter()
        .map(|(node, stamp)| {
            let _ = stamp?;
            let deadline = deadline.min(Instant::now() + SINGLE_DEVICE_BUDGET);
            check_deadline(deadline)?;
            let selected = select_path(paths.remove(&node), model, collection, deadline)?;
            selected
                .open(model, collection, None, deadline)?
                .query_output(&output, &accepts_response, deadline)
        })
        .collect();
    Ok(HidQueryResults {
        devices,
        total_devices,
    })
}

pub(crate) fn open_hid(
    model: UsbId,
    collection: HidCollection,
    target: Option<[u64; 8]>,
    timeout: Duration,
) -> Result<HidSession, HidQueryError> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or(HidQueryError::Timeout)?;
    check_deadline(deadline)?;
    let power = power_generation()?;
    if let Some(binding) = target
        && binding[6..] != power
    {
        return Err(HidQueryError::Disconnected);
    }
    let inventory = scan_usb(&[model]).map_err(discovery_error)?;
    let owner = select_owner(
        inventory
            .physical
            .iter()
            .filter_map(|(&node, device)| device.as_ref().map(|_| node)),
        target,
    )?;
    check_deadline(deadline)?;
    let stamp = arrival(owner)?;
    if let Some(binding) = target
        && binding[1] != stamp
    {
        return Err(HidQueryError::Disconnected);
    }
    let mut paths = collection_paths(
        &inventory,
        &BTreeMap::from([(owner, Ok(stamp))]),
        model,
        collection,
        deadline,
    )?;
    let selected =
        select_path(paths.remove(&owner), model, collection, deadline).map_err(|error| {
            if target.is_some() && error == HidQueryError::NoMatchingCollection {
                HidQueryError::Disconnected
            } else {
                error
            }
        })?;
    let binding = if let Some(expected) = target {
        selected.attachment.verify_binding(power, expected)?;
        expected
    } else {
        selected.attachment.binding(power)
    };
    selected.open(model, collection, Some(binding), deadline)
}

fn select_owner(
    owners: impl IntoIterator<Item = u32>,
    target: Option<[u64; 8]>,
) -> Result<u32, HidQueryError> {
    let mut owners = owners.into_iter();
    if let Some(target) = target {
        return owners
            .find(|&owner| u64::from(owner) == target[0])
            .ok_or(HidQueryError::Disconnected);
    }
    let owner = owners.next().ok_or(HidQueryError::Disconnected)?;
    if owners.next().is_some() {
        return Err(HidQueryError::AmbiguousCollection);
    }
    Ok(owner)
}

fn select_direct_owner(
    owners: impl IntoIterator<Item = u32>,
    target: Option<[u64; 8]>,
) -> Result<u32, HidQueryError> {
    let owner = select_owner(owners, None)?;
    if target.is_some_and(|target| u64::from(owner) != target[0]) {
        return Err(HidQueryError::Disconnected);
    }
    Ok(owner)
}

fn select_path(
    candidates: Option<Vec<Result<CollectionPath, HidQueryError>>>,
    model: UsbId,
    collection: HidCollection,
    deadline: Instant,
) -> Result<CollectionPath, HidQueryError> {
    unique_collection(candidates.into_iter().flatten().map(|candidate| {
        confirm_descriptor(candidate?, model, collection, deadline, matches_descriptor)
    }))
}

fn discovery_error(error: DiscoveryError) -> HidQueryError {
    match error {
        DiscoveryError::UnsupportedPlatform => HidQueryError::UnsupportedPlatform,
        DiscoveryError::Windows { operation, code } => win_error(operation, code),
    }
}

fn output_report(collection: HidCollection, request: &[u8]) -> Result<Vec<u8>, HidQueryError> {
    let len = usize::from(collection.output_report_bytes);
    if collection.input_report_bytes == 0
        || request.first().copied() != Some(collection.output_report_id)
        || request.len() > len
    {
        return Err(HidQueryError::InvalidReport);
    }
    let mut output = vec![0; len];
    output[..request.len()].copy_from_slice(request);
    Ok(output)
}

type Candidates = BTreeMap<u32, Vec<Result<CollectionPath, HidQueryError>>>;

fn collection_paths(
    inventory: &Inventory,
    owners: &BTreeMap<u32, Result<u64, HidQueryError>>,
    model: UsbId,
    collection: HidCollection,
    deadline: Instant,
) -> Result<Candidates, HidQueryError> {
    collection_paths_with(owners, model, collection, deadline, |node| {
        Ok(inventory.composite_hid_owner(node, model, parent))
    })
}

fn collection_paths_with(
    owners: &BTreeMap<u32, Result<u64, HidQueryError>>,
    model: UsbId,
    collection: HidCollection,
    deadline: Instant,
    owner_of: impl Fn(u32) -> Result<Option<(u32, u32)>, HidQueryError>,
) -> Result<Candidates, HidQueryError> {
    let interface_id = composite_interface_id(model, collection.interface_number);
    let mut candidates: Candidates = BTreeMap::new();
    visit_hid_interfaces(deadline, |set, entry, device, bytes| {
        let Some((owner, interface)) = owner_of(device)? else {
            return Ok(());
        };
        let Some(&Ok(owner_arrival)) = owners.get(&owner) else {
            return Ok(());
        };
        let path = match has_interface_id(interface, &interface_id) {
            Ok(false) => return Ok(()),
            Err(error) => Err(error),
            Ok(true) => (|| {
                Ok(CollectionPath {
                    attachment: Attachment {
                        owner: (owner, owner_arrival),
                        interface: (interface, arrival(interface)?),
                        collection: (device, arrival(device)?),
                    },
                    path: interface_path(set, entry, bytes, device)?,
                })
            })(),
        };
        candidates.entry(owner).or_default().push(path);
        Ok(())
    })?;
    Ok(candidates)
}

fn composite_interface_id(model: UsbId, interface_number: u8) -> Vec<u16> {
    format!(
        r"USB\VID_{:04X}&PID_{:04X}&MI_{:02X}",
        model.vid, model.pid, interface_number,
    )
    .encode_utf16()
    .collect()
}

fn visit_hid_interfaces(
    deadline: Instant,
    mut visit: impl FnMut(&DeviceSet, &SP_DEVICE_INTERFACE_DATA, u32, u32) -> Result<(), HidQueryError>,
) -> Result<(), HidQueryError> {
    let mut guid = GUID::default();
    // SAFETY: Windows writes the HID class GUID into our output buffer.
    unsafe { HidD_GetHidGuid(&mut guid) };
    let set = DeviceSet::present(&guid).map_err(discovery_error)?;
    for index in 0.. {
        check_deadline(deadline)?;
        let mut entry = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: set is valid, entry is initialized with its ABI size, and
        // a null devinfo filter enumerates all present HID interfaces.
        if unsafe { SetupDiEnumDeviceInterfaces(set.0, null(), &guid, index, &mut entry) } == 0 {
            let code = last_error();
            if code == ERROR_NO_MORE_ITEMS {
                return Ok(());
            }
            return Err(win_error("SetupDiEnumDeviceInterfaces", code));
        }
        let (device, bytes) = interface_device(&set, &entry)?;
        visit(&set, &entry, device, bytes)?;
    }
    unreachable!()
}

fn proven_parent(node: u32) -> Result<u32, HidQueryError> {
    let mut parent = 0;
    // SAFETY: node is local, and the out pointer is valid for one DEVINST.
    let status = unsafe { CM_Get_Parent(&mut parent, node, 0) };
    if status != CR_SUCCESS {
        return Err(config_error("CM_Get_Parent", status));
    }
    Ok(parent)
}

fn interface_device(
    set: &DeviceSet,
    entry: &SP_DEVICE_INTERFACE_DATA,
) -> Result<(u32, u32), HidQueryError> {
    let mut need = 0;
    let mut info = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    // SAFETY: the set owns this entry. With a null detail buffer Windows
    // returns ERROR_INSUFFICIENT_BUFFER and populates both out parameters.
    let success = unsafe {
        SetupDiGetDeviceInterfaceDetailW(set.0, entry, null_mut(), 0, &mut need, &mut info)
    };
    if success == 0 {
        let code = last_error();
        if code == ERROR_INSUFFICIENT_BUFFER {
            return Ok((info.DevInst, need));
        }
        return Err(win_error("SetupDiGetDeviceInterfaceDetailW", code));
    }
    Err(HidQueryError::NoMatchingCollection)
}

fn interface_path(
    set: &DeviceSet,
    entry: &SP_DEVICE_INTERFACE_DATA,
    bytes: u32,
    node: u32,
) -> Result<Vec<u16>, HidQueryError> {
    let offset = offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    if bytes < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32
        || bytes > MAX_INTERFACE_PATH_BYTES
        || !bytes.is_multiple_of(2)
    {
        return Err(HidQueryError::NoMatchingCollection);
    }
    let mut storage = vec![0u32; (bytes as usize).div_ceil(size_of::<u32>())];
    let detail = storage
        .as_mut_ptr()
        .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let mut info = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    // SAFETY: storage is aligned and large enough for the ABI header and
    // requested byte count. The entry belongs to this still-live set.
    let success = unsafe {
        (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        SetupDiGetDeviceInterfaceDetailW(set.0, entry, detail, bytes, null_mut(), &mut info)
    };
    if success == 0 {
        return Err(last_win_error("SetupDiGetDeviceInterfaceDetailW"));
    }
    if info.DevInst != node {
        return Err(HidQueryError::Disconnected);
    }
    // SAFETY: the UTF-16 tail is aligned and fully backed by the initialized
    // allocation. Only the bytes passed to SetupAPI may contain the path.
    let tail = unsafe {
        std::slice::from_raw_parts(
            storage.as_ptr().cast::<u8>().add(offset).cast::<u16>(),
            (bytes as usize - offset) / size_of::<u16>(),
        )
    };
    let end = tail
        .iter()
        .position(|&word| word == 0)
        .filter(|&end| end > 0)
        .ok_or(HidQueryError::NoMatchingCollection)?;
    Ok(tail[..=end].to_vec())
}

fn has_interface_id(node: u32, expected: &[u16]) -> Result<bool, HidQueryError> {
    with_node_hardware_ids(node, |data| {
        data.split(|&word| word == 0)
            .take_while(|id| !id.is_empty())
            .any(|id| {
                id.len() == expected.len()
                    && id.iter().zip(expected).all(|(&found, &expected)| {
                        char::from_u32(found.into()).is_some_and(|found| {
                            found.eq_ignore_ascii_case(&(expected as u8 as char))
                        })
                    })
            })
    })
}

fn with_node_hardware_ids<T>(
    node: u32,
    use_ids: impl FnOnce(&[u16]) -> T,
) -> Result<T, HidQueryError> {
    let mut words = [0u16; 256];
    let mut bytes = size_of_val(&words) as u32;
    let mut kind = 0;
    // SAFETY: words is writable for bytes; kind and bytes are out parameters.
    let status = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            node,
            CM_DRP_HARDWAREID,
            &mut kind,
            words.as_mut_ptr().cast(),
            &mut bytes,
            0,
        )
    };
    if status != CR_SUCCESS {
        return Err(config_error("CM_Get_DevNode_Registry_PropertyW", status));
    }
    if kind != REG_MULTI_SZ || !bytes.is_multiple_of(2) || bytes as usize > size_of_val(&words) {
        return Err(HidQueryError::NoMatchingCollection);
    }
    let data = &words[..bytes as usize / 2];
    if !data.ends_with(&[0, 0]) {
        return Err(HidQueryError::NoMatchingCollection);
    }
    Ok(use_ids(data))
}

pub(super) fn arrival(node: u32) -> Result<u64, HidQueryError> {
    let mut device_status = 0;
    let mut problem = 0;
    // SAFETY: both values are writable local out parameters.
    let status = unsafe { CM_Get_DevNode_Status(&mut device_status, &mut problem, node, 0) };
    if status != CR_SUCCESS {
        return Err(config_error("CM_Get_DevNode_Status", status));
    }
    if device_status & DN_STARTED == 0 {
        return Err(HidQueryError::Disconnected);
    }

    let mut time = 0u64;
    let mut kind = 0;
    let mut bytes = size_of_val(&time) as u32;
    // SAFETY: the FILETIME output has eight writable bytes, and the remaining
    // out parameters and property key are valid for the duration of the call.
    let status = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_LastArrivalDate,
            &mut kind,
            (&mut time as *mut u64).cast(),
            &mut bytes,
            0,
        )
    };
    if status != CR_SUCCESS {
        return Err(config_error("CM_Get_DevNode_PropertyW", status));
    }
    if kind != DEVPROP_TYPE_FILETIME || bytes as usize != size_of_val(&time) || time == 0 {
        return Err(HidQueryError::NoMatchingCollection);
    }
    Ok(time)
}

struct CollectionPath {
    attachment: Attachment,
    // Private to this check. Windows symbolic paths are opaque.
    path: Vec<u16>,
}

#[derive(Clone, Copy)]
struct Attachment {
    owner: (u32, u64),
    interface: (u32, u64),
    collection: (u32, u64),
}

impl Attachment {
    fn binding(self, power: [u64; 2]) -> [u64; 8] {
        [
            self.owner.0.into(),
            self.owner.1,
            self.interface.0.into(),
            self.interface.1,
            self.collection.0.into(),
            self.collection.1,
            power[0],
            power[1],
        ]
    }

    fn verify_binding(self, power: [u64; 2], expected: [u64; 8]) -> Result<(), HidQueryError> {
        if self.binding(power) != expected {
            return Err(HidQueryError::Disconnected);
        }
        Ok(())
    }

    fn verify(
        self,
        collection: u32,
        parent_of: impl Fn(u32) -> Option<u32>,
        stamp: impl Fn(u32) -> Result<u64, HidQueryError>,
    ) -> Result<(), HidQueryError> {
        if collection != self.collection.0
            || parent_of(collection) != Some(self.interface.0)
            || parent_of(self.interface.0) != Some(self.owner.0)
        {
            return Err(HidQueryError::Disconnected);
        }
        for (node, expected) in [self.collection, self.interface, self.owner] {
            if stamp(node)? != expected {
                return Err(HidQueryError::Disconnected);
            }
        }
        Ok(())
    }
}

fn confirm_descriptor(
    candidate: CollectionPath,
    model: UsbId,
    collection: HidCollection,
    deadline: Instant,
    matches: DescriptorMatch,
) -> Result<Option<CollectionPath>, HidQueryError> {
    check_deadline(deadline)?;
    candidate.verify_attachment()?;
    let descriptor = Handle::open(&candidate.path, 0, 0)?;
    Ok(matches(&descriptor, model, collection)?.then_some(candidate))
}

impl CollectionPath {
    fn verify_attachment(&self) -> Result<(), HidQueryError> {
        self.attachment
            .verify(device_node(&self.path)?, parent, arrival)
    }

    fn open(
        self,
        model: UsbId,
        collection: HidCollection,
        binding: Option<[u64; 8]>,
        deadline: Instant,
    ) -> Result<HidSession, HidQueryError> {
        self.open_with(model, collection, binding, deadline, matches_descriptor)
    }

    fn open_with(
        self,
        model: UsbId,
        collection: HidCollection,
        binding: Option<[u64; 8]>,
        deadline: Instant,
        matches: DescriptorMatch,
    ) -> Result<HidSession, HidQueryError> {
        check_deadline(deadline)?;
        let handle = Handle::open(
            &self.path,
            GENERIC_READ | GENERIC_WRITE,
            FILE_FLAG_OVERLAPPED,
        )?;
        if !matches(&handle, model, collection)? {
            return Err(HidQueryError::NoMatchingCollection);
        }
        let opened = HidSession {
            target: self,
            collection,
            binding,
            handle,
            deadline,
        };
        opened.verify_attachment()?;
        check_deadline(deadline)?;
        Ok(opened)
    }

    fn open_with_matcher(
        self,
        model: UsbId,
        matcher: &crate::HidCollectionMatcher,
        binding: [u64; 8],
        deadline: Instant,
        matches: impl FnOnce(
            &Handle,
            UsbId,
            &crate::HidCollectionMatcher,
        ) -> Result<bool, HidQueryError>,
    ) -> Result<(CollectionPath, Handle), HidQueryError> {
        check_deadline(deadline)?;
        let desired_access = if matcher.role == crate::HidCollectionRole::EventPush
            || matcher.output_report_bytes == 0
        {
            GENERIC_READ
        } else {
            GENERIC_READ | GENERIC_WRITE
        };
        let handle = Handle::open(&self.path, desired_access, FILE_FLAG_OVERLAPPED)?;
        if !matches(&handle, model, matcher)? {
            return Err(HidQueryError::NoMatchingCollection);
        }
        self.verify_attachment()?;
        let _ = binding;
        check_deadline(deadline)?;
        Ok((self, handle))
    }
}

pub(crate) struct HidSession {
    target: CollectionPath,
    collection: HidCollection,
    binding: Option<[u64; 8]>,
    handle: Handle,
    deadline: Instant,
}

impl HidSession {
    pub(crate) fn binding(&self) -> [u64; 8] {
        self.binding.expect("public HID sessions have a binding")
    }

    pub(crate) fn query(
        &mut self,
        request: &[u8],
        accepts: impl Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, HidQueryError> {
        let output = output_report(self.collection, request)?;
        self.query_output(&output, accepts, self.report_deadline())
    }

    pub(crate) fn send(&mut self, request: &[u8]) -> Result<(), HidQueryError> {
        let output = output_report(self.collection, request)?;
        self.send_output(&output, self.report_deadline())
    }

    fn report_deadline(&self) -> Instant {
        self.deadline.min(Instant::now() + SINGLE_DEVICE_BUDGET)
    }

    fn verify_attachment(&self) -> Result<(), HidQueryError> {
        self.target.verify_attachment()?;
        if let Some(binding) = self.binding {
            self.target
                .attachment
                .verify_binding(power_generation()?, binding)?;
        }
        Ok(())
    }

    fn send_output(&self, output: &[u8], deadline: Instant) -> Result<(), HidQueryError> {
        check_deadline(deadline)?;
        self.verify_attachment()?;
        let output_len = output.len() as u32;
        let recheck = |error| recheck_failed_transfer(error, || self.verify_attachment());
        let sent = transfer(
            &self.handle,
            deadline,
            "WriteFile",
            Wait::Deadline,
            |overlapped| {
                // SAFETY: output is immutable and alive until transfer completes.
                unsafe {
                    WriteFile(
                        self.handle.0,
                        output.as_ptr(),
                        output_len,
                        null_mut(),
                        overlapped,
                    )
                }
            },
        )
        .map_err(recheck)?;
        if sent != Some(output_len) {
            return Err(HidQueryError::InvalidReport);
        }
        self.verify_attachment()?;
        check_deadline(deadline)
    }

    fn query_output(
        &self,
        output: &[u8],
        accepts_response: impl Fn(&[u8]) -> bool,
        deadline: Instant,
    ) -> Result<Vec<u8>, HidQueryError> {
        let input_len = u32::from(self.collection.input_report_bytes);
        let mut input = vec![0; input_len as usize];
        if self.binding.is_some() {
            self.verify_attachment()?;
            // A session may have queued notifications from earlier operations.
            // Drain on this handle alone before issuing the next query.
            let mut queued = 0;
            while self
                .read_input(&mut input, deadline, Wait::Queued)?
                .is_some()
            {
                queued += 1;
                if queued > MAX_QUEUED_INPUT_REPORTS {
                    return Err(HidQueryError::Timeout);
                }
            }
        }
        self.send_output(output, deadline)?;
        loop {
            let received = self
                .read_input(&mut input, deadline, Wait::Deadline)?
                .ok_or(HidQueryError::InvalidReport)?;
            if received == 0 || received > input_len {
                return Err(HidQueryError::InvalidReport);
            }
            if input[0] != self.collection.input_report_id {
                continue;
            }
            if received != input_len {
                return Err(HidQueryError::InvalidReport);
            }
            if accepts_response(&input) {
                self.verify_attachment()?;
                check_deadline(deadline)?;
                return Ok(input);
            }
        }
    }

    fn read_input(
        &self,
        input: &mut [u8],
        deadline: Instant,
        wait: Wait,
    ) -> Result<Option<u32>, HidQueryError> {
        transfer(&self.handle, deadline, "ReadFile", wait, |overlapped| {
            // SAFETY: input is writable and alive until transfer completes.
            unsafe {
                ReadFile(
                    self.handle.0,
                    input.as_mut_ptr(),
                    input.len() as u32,
                    null_mut(),
                    overlapped,
                )
            }
        })
        .map_err(|error| recheck_failed_transfer(error, || self.verify_attachment()))
    }
}

pub(super) fn power_generation() -> Result<[u64; 2], HidQueryError> {
    fn read(level: POWER_INFORMATION_LEVEL) -> Result<u64, HidQueryError> {
        let mut stamp = 0u64;
        // SAFETY: Both levels accept an eight-byte output with no input.
        // A successful read may return zero before any system sleep.
        let status =
            unsafe { CallNtPowerInformation(level, null(), 0, (&mut stamp as *mut u64).cast(), 8) };
        if status != 0 {
            return Err(win_error("CallNtPowerInformation", status as u32));
        }
        Ok(stamp)
    }
    Ok([read(LastSleepTime)?, read(LastWakeTime)?])
}

fn recheck_failed_transfer(
    error: HidQueryError,
    verify_attachment: impl FnOnce() -> Result<(), HidQueryError>,
) -> HidQueryError {
    if error != HidQueryError::Disconnected
        && verify_attachment() == Err(HidQueryError::Disconnected)
    {
        return HidQueryError::Disconnected;
    }
    error
}

fn device_node(path: &[u16]) -> Result<u32, HidQueryError> {
    let mut instance_id = [0u16; 512];
    let mut bytes = size_of_val(&instance_id) as u32;
    let mut kind = 0;
    // SAFETY: path is the terminated name returned by SetupAPI. The buffer is
    // writable for the supplied byte count and holds only private PnP data.
    let status = unsafe {
        CM_Get_Device_Interface_PropertyW(
            path.as_ptr(),
            &DEVPKEY_Device_InstanceId,
            &mut kind,
            instance_id.as_mut_ptr().cast(),
            &mut bytes,
            0,
        )
    };
    if status != CR_SUCCESS {
        return Err(config_error("CM_Get_Device_Interface_PropertyW", status));
    }
    if kind != DEVPROP_TYPE_STRING
        || !bytes.is_multiple_of(2)
        || bytes as usize > size_of_val(&instance_id)
        || bytes < 4
        || instance_id[bytes as usize / 2 - 1] != 0
        || instance_id[0] == 0
    {
        return Err(HidQueryError::NoMatchingCollection);
    }
    let mut node = 0;
    // SAFETY: the property contains a terminated instance ID from Windows.
    // Flags 0 requests a present local device and never a phantom devnode.
    let status = unsafe { CM_Locate_DevNodeW(&mut node, instance_id.as_ptr(), 0) };
    if status != CR_SUCCESS {
        return Err(config_error("CM_Locate_DevNodeW", status));
    }
    Ok(node)
}

type DescriptorMatch = fn(&Handle, UsbId, HidCollection) -> Result<bool, HidQueryError>;

fn matches_descriptor(
    handle: &Handle,
    model: UsbId,
    expected: HidCollection,
) -> Result<bool, HidQueryError> {
    matches_descriptor_with(handle, model, expected, |preparsed, caps| {
        Ok(preparsed.supports_report(
            HidP_Input,
            expected.input_report_id,
            caps.NumberInputButtonCaps,
            caps.NumberInputValueCaps,
        )? && preparsed.supports_report(
            HidP_Output,
            expected.output_report_id,
            caps.NumberOutputButtonCaps,
            caps.NumberOutputValueCaps,
        )?)
    })
}

fn matches_descriptor_with(
    handle: &Handle,
    model: UsbId,
    expected: HidCollection,
    ids_match: impl FnOnce(&PreparsedData, &HIDP_CAPS) -> Result<bool, HidQueryError>,
) -> Result<bool, HidQueryError> {
    let mut attributes = HIDD_ATTRIBUTES {
        Size: size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // SAFETY: handle is live and attributes is initialized with its ABI size.
    if !unsafe { HidD_GetAttributes(handle.0, &mut attributes) } {
        return Err(last_win_error("HidD_GetAttributes"));
    }
    if attributes.VendorID != model.vid || attributes.ProductID != model.pid {
        return Ok(false);
    }
    let mut preparsed = 0;
    // SAFETY: Windows writes an opaque owned descriptor into preparsed.
    if !unsafe { HidD_GetPreparsedData(handle.0, &mut preparsed) } {
        return Err(last_win_error("HidD_GetPreparsedData"));
    }
    if preparsed == 0 {
        return Err(HidQueryError::NoMatchingCollection);
    }
    let preparsed = PreparsedData(preparsed);
    let mut caps = HIDP_CAPS::default();
    // SAFETY: the preparsed data and caps buffer are valid and live.
    let status = unsafe { HidP_GetCaps(preparsed.0, &mut caps) };
    if status != HIDP_STATUS_SUCCESS {
        return Err(win_error("HidP_GetCaps", status as u32));
    }
    if (
        caps.UsagePage,
        caps.Usage,
        caps.InputReportByteLength,
        caps.OutputReportByteLength,
    ) != (
        expected.usage_page,
        expected.usage,
        expected.input_report_bytes,
        expected.output_report_bytes,
    ) {
        return Ok(false);
    }
    ids_match(&preparsed, &caps)
}

struct PreparsedData(PHIDP_PREPARSED_DATA);

impl PreparsedData {
    fn report_ids(
        &self,
        kind: HIDP_REPORT_TYPE,
        button_count: u16,
        value_count: u16,
    ) -> Result<Vec<u8>, HidQueryError> {
        let mut ids = Vec::new();
        if button_count != 0 {
            let mut n = button_count;
            let mut caps = vec![HIDP_BUTTON_CAPS::default(); usize::from(n)];
            // SAFETY: the descriptor is live, and caps has the input capacity.
            let status = unsafe { HidP_GetButtonCaps(kind, caps.as_mut_ptr(), &mut n, self.0) };
            if status != HIDP_STATUS_SUCCESS {
                return Err(win_error("HidP_GetButtonCaps", status as u32));
            }
            let caps = caps
                .get(..usize::from(n))
                .ok_or(HidQueryError::NoMatchingCollection)?;
            for cap in caps {
                if !ids.contains(&cap.ReportID) {
                    ids.push(cap.ReportID);
                }
            }
        }
        if value_count != 0 {
            let mut n = value_count;
            let mut caps = vec![HIDP_VALUE_CAPS::default(); usize::from(n)];
            // SAFETY: the descriptor is live, and caps has the input capacity.
            let status = unsafe { HidP_GetValueCaps(kind, caps.as_mut_ptr(), &mut n, self.0) };
            if status != HIDP_STATUS_SUCCESS {
                return Err(win_error("HidP_GetValueCaps", status as u32));
            }
            let caps = caps
                .get(..usize::from(n))
                .ok_or(HidQueryError::NoMatchingCollection)?;
            for cap in caps {
                if !ids.contains(&cap.ReportID) {
                    ids.push(cap.ReportID);
                }
            }
        }
        Ok(ids)
    }

    fn supports_report(
        &self,
        kind: HIDP_REPORT_TYPE,
        id: u8,
        button_count: u16,
        value_count: u16,
    ) -> Result<bool, HidQueryError> {
        Ok(self
            .report_ids(kind, button_count, value_count)?
            .contains(&id))
    }
}

impl Drop for PreparsedData {
    fn drop(&mut self) {
        // SAFETY: the guard uniquely owns data returned by HidD_GetPreparsedData.
        unsafe { HidD_FreePreparsedData(self.0) };
    }
}

struct Handle(HANDLE);

impl Handle {
    fn open(path: &[u16], desired_access: u32, flags: u32) -> Result<Self, HidQueryError> {
        #[cfg(test)]
        probe::opened(desired_access);
        // SAFETY: path is a null-terminated name from SetupAPI. Local access is
        // shared with the OS/other clients and opens only an existing path.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                desired_access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_win_error("CreateFileW"));
        }
        Ok(Self(handle))
    }

    fn event() -> Result<Self, HidQueryError> {
        // SAFETY: create a new, unnamed, manual-reset event without security options.
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(last_win_error("CreateEventW"));
        }
        Ok(Self(event))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: self uniquely owns a successful local CreateFileW/CreateEventW.
        unsafe { CloseHandle(self.0) };
    }
}

#[derive(Clone, Copy)]
enum Wait {
    Deadline,
    Queued,
}

fn transfer(
    handle: &Handle,
    deadline: Instant,
    operation: &'static str,
    mode: Wait,
    start: impl FnOnce(*mut OVERLAPPED) -> BOOL,
) -> Result<Option<u32>, HidQueryError> {
    check_deadline(deadline)?;
    let event = Handle::event()?;
    let mut state = OVERLAPPED {
        hEvent: event.0,
        ..Default::default()
    };
    let pending = &raw mut state;
    #[cfg(test)]
    probe::report(operation);
    if start(pending) == 0 {
        let code = last_error();
        if code != ERROR_IO_PENDING {
            return Err(win_error(operation, code));
        }
    }

    let wait = deadline.saturating_duration_since(Instant::now());
    let millis = match mode {
        Wait::Deadline => wait
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(u32::MAX - 1)) as u32,
        Wait::Queued => 0,
    };
    let mut count = 0;
    // SAFETY: this is the same opened handle and OVERLAPPED provided to
    // ReadFile/WriteFile. Both out buffers and the event remain valid.
    if unsafe { GetOverlappedResultEx(handle.0, pending, &mut count, millis, 0) } != 0 {
        return Ok(Some(count));
    }
    let code = last_error();
    // SAFETY: cancel targets just this operation. The driver can complete
    // concurrently or ignore cancellation. Reap before releasing either
    // buffer or event. The enclosing supervised worker has a hard deadline.
    let completed = unsafe {
        CancelIoEx(handle.0, pending);
        GetOverlappedResult(handle.0, pending, &mut count, 1)
    };
    if matches!(mode, Wait::Queued) && code == ERROR_IO_INCOMPLETE {
        if completed != 0 {
            return Ok(Some(count));
        }
        let completion = last_error();
        return if completion == ERROR_OPERATION_ABORTED {
            Ok(None)
        } else {
            Err(win_error(operation, completion))
        };
    }
    if code == WAIT_TIMEOUT || wait.is_zero() {
        return Err(HidQueryError::Timeout);
    }
    Err(win_error(operation, code))
}

fn check_deadline(deadline: Instant) -> Result<(), HidQueryError> {
    if Instant::now() >= deadline {
        return Err(HidQueryError::Timeout);
    }
    Ok(())
}

fn last_error() -> u32 {
    // SAFETY: use on the same thread immediately after its failed Windows call.
    unsafe { GetLastError() }
}

fn last_win_error(operation: &'static str) -> HidQueryError {
    win_error(operation, last_error())
}

fn win_error(operation: &'static str, code: u32) -> HidQueryError {
    match code {
        ERROR_DEVICE_NOT_CONNECTED
        | ERROR_DEV_NOT_EXIST
        | ERROR_FILE_NOT_FOUND
        | ERROR_NO_SUCH_DEVICE
        | ERROR_NO_SUCH_DEVINST
        | ERROR_NO_SUCH_DEVICE_INTERFACE => HidQueryError::Disconnected,
        _ => HidQueryError::Windows { operation, code },
    }
}

fn config_error(operation: &'static str, status: u32) -> HidQueryError {
    if status == CR_NO_SUCH_DEVINST {
        return HidQueryError::Disconnected;
    }
    // SAFETY: wraps a Config Manager return code; the fallback is Win32.
    win_error(operation, unsafe {
        CM_MapCrToWin32Err(status, ERROR_GEN_FAILURE)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_requires_one_physical_owner_and_rejects_a_changed_power_epoch() {
        let first = Attachment {
            owner: (10, 101),
            interface: (11, 102),
            collection: (12, 103),
        };
        let second = Attachment {
            owner: (20, 201),
            interface: (21, 202),
            collection: (22, 203),
        };
        let power = [500, 600];
        let token = first.binding(power);
        assert_eq!(select_owner([10], None), Ok(10));
        assert_eq!(
            select_owner([10, 20], None),
            Err(HidQueryError::AmbiguousCollection)
        );
        assert_eq!(select_owner([20, 10], Some(token)), Ok(10));
        assert_eq!(
            select_owner([20], Some(token)),
            Err(HidQueryError::Disconnected)
        );
        assert_eq!(first.verify_binding(power, token), Ok(()));
        assert_eq!(
            first.verify_binding([700, 800], token),
            Err(HidQueryError::Disconnected)
        );
        assert_eq!(
            second.verify_binding(power, token),
            Err(HidQueryError::Disconnected)
        );
    }

    #[test]
    fn direct_reopen_rejects_a_second_physical_device_even_when_the_expected_one_is_online() {
        let target = Attachment {
            owner: (10, 101),
            interface: (11, 102),
            collection: (12, 103),
        }
        .binding([500, 600]);

        assert_eq!(select_direct_owner([10], Some(target)), Ok(10));
        assert_eq!(
            select_direct_owner([10, 20], Some(target)),
            Err(HidQueryError::AmbiguousCollection)
        );
        assert_eq!(
            select_direct_owner([20], Some(target)),
            Err(HidQueryError::Disconnected)
        );
        assert_eq!(
            select_direct_owner([10, 20], None),
            Err(HidQueryError::AmbiguousCollection)
        );
    }

    #[test]
    fn a_failed_transfer_reports_disconnect_only_with_attachment_evidence() {
        let original = Attachment {
            owner: (10, 101),
            interface: (11, 102),
            collection: (12, 103),
        };
        let parent = |node| match node {
            12 => Some(11),
            11 => Some(10),
            _ => None,
        };
        let arrival = |node| Ok(91 + u64::from(node));
        let transfer_error = HidQueryError::Windows {
            operation: "ReadFile",
            code: ERROR_OPERATION_ABORTED,
        };
        assert_eq!(
            recheck_failed_transfer(HidQueryError::Timeout, || {
                original.verify(12, parent, arrival)
            }),
            HidQueryError::Timeout,
        );
        assert_eq!(
            recheck_failed_transfer(transfer_error, || original.verify(12, |_| None, arrival)),
            HidQueryError::Disconnected,
        );
        assert_eq!(
            recheck_failed_transfer(transfer_error, || Err(HidQueryError::NoMatchingCollection)),
            transfer_error,
        );
    }

    #[test]
    fn a_reused_devnode_or_a_path_pointing_to_another_collection_cannot_be_queried() {
        let original = Attachment {
            owner: (10, 101),
            interface: (11, 102),
            collection: (12, 103),
        };
        let parent = |node| match node {
            12 => Some(11),
            11 => Some(10),
            _ => None,
        };
        let arrival = |node| match node {
            10 => Ok(101),
            11 => Ok(102),
            12 => Ok(103),
            _ => Err(HidQueryError::Disconnected),
        };

        assert_eq!(original.verify(12, parent, arrival), Ok(()));
        assert_eq!(
            original.verify(22, parent, arrival),
            Err(HidQueryError::Disconnected),
        );
        assert_eq!(
            original.verify(12, parent, |node| {
                if node == 10 { Ok(112) } else { arrival(node) }
            }),
            Err(HidQueryError::Disconnected),
        );
    }
}
