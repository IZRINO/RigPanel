//! Discover present USB hardware and perform bounded HID queries.

mod events;
pub use events::{
    DirectoryPoll, DirectoryWatcher, EventSubscription, GenerationSnapshot, KernelEvent,
    KernelEventBus, KernelEventKind, NextEvent,
};

mod hid;
pub use hid::{
    DirectHidCollectionSet, DirectHidError, DirectHidEventReader, DirectHidQuery, DirectHidSession,
    DirectHidTarget, EventReadOutcome, HidCollection, HidCollectionMatcher, HidCollectionRole,
    HidEventStopHandle, HidQueryError, HidQueryResults, HidQueueBudget, HidSession,
    MAX_HID_COLLECTIONS_V4, MAX_HID_REPORT_BYTES_V4, MAX_HID_REPORT_IDS_V4, open_direct_hid,
    open_direct_hid_event_reader, open_direct_hid_matcher, open_direct_hid_set, open_hid,
    query_hid,
};

mod hid_metadata;
pub use hid_metadata::{
    HidCollectionMetadata, HidDescriptorMetadata, HidListError, HidMetadataGroup, HidMetadataIssue,
    HidParentKind, HidReportMetadata, list_hid_collections,
};

#[cfg(feature = "core-audio")]
mod core_audio;
#[cfg(feature = "core-audio")]
pub use core_audio::{
    AudioEndpointFlow, CoreAudioEndpoint, CoreAudioEndpointCandidate, CoreAudioEndpointState,
    CoreAudioError, CoreAudioPort, CoreAudioTarget, MAX_TOPOLOGY_WALK_HOPS,
    VOLUME_READBACK_EPSILON, nearest_physical_usb, read_endpoint_state, read_usb_audio_state,
    resolve_proven_endpoints, resolve_target_endpoint, resolve_usb_audio_endpoint,
    resolve_usb_audio_endpoints, set_usb_audio_mute, set_usb_audio_volume, validate_volume,
    verify_endpoint_topology, write_mute_verified, write_volume_verified,
};

#[cfg(feature = "ble-gatt")]
mod ble_gatt;
#[cfg(feature = "ble-gatt")]
pub use ble_gatt::{
    BATTERY_LEVEL_CHARACTERISTIC_UUID, BATTERY_SERVICE_UUID, BleGattClient, BleGattError,
    BleLinkState, BleLinkStateMachine, BleLinkTransition, BleSupervisionTimeout, BleUuid,
    DEFAULT_BLE_SUPERVISION_TIMEOUT, DEVICE_INFO_SERVICE_UUID,
    FIRMWARE_REVISION_CHARACTERISTIC_UUID, GattWhitelist, MANUFACTURER_NAME_CHARACTERISTIC_UUID,
    MAX_BLE_SUPERVISION_TIMEOUT, MAX_GATT_VALUE_BYTES, MIN_BLE_SUPERVISION_TIMEOUT,
    MODEL_NUMBER_CHARACTERISTIC_UUID,
};

mod foreground;
pub use foreground::{ForegroundError, ForegroundEvent, ForegroundObserver, process_image_name};

mod raw_input;
pub use raw_input::{
    HID_PAGE_BUTTON, HID_PAGE_CONSUMER, HID_PAGE_KEYBOARD, RAW_KEY_BREAK, RAW_KEY_E0, RAW_KEY_E1,
    RAW_MOUSE_BUTTON_4_DOWN, RAW_MOUSE_BUTTON_4_UP, RAW_MOUSE_BUTTON_5_DOWN, RAW_MOUSE_BUTTON_5_UP,
    RAW_MOUSE_HWHEEL, RAW_MOUSE_LEFT_DOWN, RAW_MOUSE_LEFT_UP, RAW_MOUSE_MIDDLE_DOWN,
    RAW_MOUSE_MIDDLE_UP, RAW_MOUSE_RIGHT_DOWN, RAW_MOUSE_RIGHT_UP, RAW_MOUSE_WHEEL, RawDeviceKey,
    RawHidUsage, RawInputError, RawInputEvent, RawInputObserver, RawInputState,
    decode_raw_mouse_buttons, hash_device_path, parse_usb_id_from_device_path,
    scancode_to_hid_usage,
};

mod host_input;
pub use host_input::{
    HeldInput, HeldInputTracker, HostInputError, HostInputSink, HostMouseButton, TrackedHostInput,
    WindowsSendInputSink, hid_usage_to_scancode,
};

#[cfg(windows)]
mod windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UsbId {
    pub vid: u16,
    pub pid: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioEndpoints {
    pub playback: usize,
    pub capture: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbDevice {
    pub id: UsbId,
    /// Counts of presently enumerated PnP endpoints, not stream health.
    /// `None` means their inventory could not be obtained reliably.
    pub endpoints: Option<AudioEndpoints>,
}

/// Limit the size of model connection evidence. Discovery still counts every device.
pub const MAX_CONNECTION_EVIDENCE_DEVICES: usize = 16;

pub struct UsbPresence {
    pub count: usize,
    pub evidence: Option<UsbConnectionEvidence>,
}

/// Transient local PnP evidence. For comparison in memory and over the local
/// worker pipe only. It contains neither an instance string nor a serial number.
pub struct UsbConnectionEvidence {
    pub power: [u64; 2],
    pub arrivals: Vec<(u32, u64)>,
}

/// A PnP-only view of the HID collections beneath one unique physical owner.
pub struct HidTopologyRequest {
    pub model: UsbId,
    pub interface_number: u8,
    pub owner: (u32, u64),
    pub power: [u64; 2],
}

/// A discovery-stage error. Contains no instance identifiers or device paths.
#[derive(Debug)]
pub enum DiscoveryError {
    UnsupportedPlatform,
    Windows { operation: &'static str, code: u32 },
}

impl std::fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("USB discovery requires Windows"),
            Self::Windows { operation, code } => write!(f, "{operation}: Windows error {code}"),
        }
    }
}

impl std::error::Error for DiscoveryError {}

/// Match the catalog on startup. Only USB PnP properties are examined.
/// Does not enumerate audio endpoints or start any device plugin.
pub fn connected_usb(models: &[UsbId]) -> Result<Vec<UsbId>, DiscoveryError> {
    if models.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(windows)]
    {
        windows::connected_usb(models)
    }
    #[cfg(not(windows))]
    {
        Err(DiscoveryError::UnsupportedPlatform)
    }
}

/// Model counts in input order, with connection evidence only when every
/// matched physical device can be accounted for. Uses read-only PnP properties.
pub fn usb_presence(models: &[UsbId]) -> Result<Vec<UsbPresence>, DiscoveryError> {
    if models.is_empty() {
        return Ok(Vec::new());
    }
    usb_presence_and_models(models).map(|(presence, _)| presence)
}

/// One PnP scan for existing plugin presence and model-only recommendations.
/// The second result contains no per-instance information and opens no HID handles.
pub fn usb_presence_and_models(
    models: &[UsbId],
) -> Result<(Vec<UsbPresence>, Vec<UsbId>), DiscoveryError> {
    usb_presence_snapshot(models, false)
}

/// Read the complete USB inventory for a physical count. A missing hardware
/// ID makes that count unprovable; missing arrival evidence only affects cache retention.
pub fn complete_usb_presence_and_models(
    models: &[UsbId],
) -> Result<(Vec<UsbPresence>, Vec<UsbId>), DiscoveryError> {
    usb_presence_snapshot(models, true)
}

fn usb_presence_snapshot(
    models: &[UsbId],
    require_all_ids: bool,
) -> Result<(Vec<UsbPresence>, Vec<UsbId>), DiscoveryError> {
    #[cfg(windows)]
    {
        windows::usb_presence_and_models(models, require_all_ids)
    }
    #[cfg(not(windows))]
    {
        let _ = (models, require_all_ids);
        Err(DiscoveryError::UnsupportedPlatform)
    }
}

/// Return the complete current collection bindings for each requested USB
/// interface, in input order. Missing evidence yields `None` for that request.
/// This only enumerates local PnP metadata and opens no HID handles.
pub fn hid_collection_topologies(requests: &[HidTopologyRequest]) -> Vec<Option<Vec<[u64; 8]>>> {
    #[cfg(windows)]
    {
        windows::hid_collection_topologies(requests)
    }
    #[cfg(not(windows))]
    {
        vec![None; requests.len()]
    }
}

/// Take one read-only snapshot of the physical USB devices matching `models`.
/// Composite functions and friendly names never qualify as independent matches.
/// Identical boxes appear once each; no persistent hardware identity is exposed.
/// Call from a background worker: Windows enumeration is synchronous.
pub fn discover(models: &[UsbId]) -> Result<Vec<UsbDevice>, DiscoveryError> {
    if models.is_empty() {
        return Ok(Vec::new());
    }
    #[cfg(windows)]
    {
        windows::discover(models)
    }
    #[cfg(not(windows))]
    {
        Err(DiscoveryError::UnsupportedPlatform)
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
enum Flow {
    Playback,
    Capture,
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct Inventory {
    models: Vec<(UsbId, String)>,
    model_ids: std::collections::BTreeSet<UsbId>,
    // Transient device nodes form the scan graph and connection evidence.
    // Unmatched physical devices remain boundaries for endpoint ancestry.
    physical: std::collections::BTreeMap<u32, Option<UsbDevice>>,
}

#[cfg(any(windows, test))]
impl Inventory {
    fn new(models: &[UsbId]) -> Self {
        Self {
            models: models
                .iter()
                .map(|&id| (id, format!(r"USB\VID_{:04X}&PID_{:04X}", id.vid, id.pid)))
                .collect(),
            ..Self::default()
        }
    }

    fn usb<'a>(&mut self, node: u32, ids: impl IntoIterator<Item = &'a str>) {
        let matched = ids.into_iter().find_map(|hardware_id| {
            if let Some(id) = physical_usb_model(hardware_id) {
                self.model_ids.insert(id);
            }
            self.models
                .iter()
                .find(|(_, expected)| hardware_id.eq_ignore_ascii_case(expected))
                .map(|&(id, _)| UsbDevice {
                    id,
                    endpoints: Some(AudioEndpoints::default()),
                })
        });
        self.physical.insert(node, matched);
    }

    fn model_ids(&self) -> Vec<UsbId> {
        self.model_ids.iter().copied().collect()
    }

    fn presence(
        &self,
        models: &[UsbId],
        power: Option<[u64; 2]>,
        mut arrival: impl FnMut(u32) -> Option<u64>,
    ) -> Vec<UsbPresence> {
        models
            .iter()
            .map(|model| {
                let nodes = self.physical.iter().filter_map(|(&node, found)| {
                    found.filter(|device| device.id == *model).map(|_| node)
                });
                let count = nodes.clone().count();
                let evidence = power
                    .filter(|_| (1..=MAX_CONNECTION_EVIDENCE_DEVICES).contains(&count))
                    .and_then(|power| {
                        let arrivals: Option<Vec<_>> = nodes
                            .map(|node| {
                                arrival(node)
                                    .filter(|&stamp| stamp != 0)
                                    .map(|stamp| (node, stamp))
                            })
                            .collect();
                        Some(UsbConnectionEvidence {
                            power,
                            arrivals: arrivals?,
                        })
                    });
                UsbPresence { count, evidence }
            })
            .collect()
    }

    fn composite_hid_owner(
        &self,
        collection: u32,
        model: UsbId,
        parent: impl Fn(u32) -> Option<u32>,
    ) -> Option<(u32, u32)> {
        let interface = parent(collection)?;
        let physical = parent(interface)?;
        let device = self.physical.get(&physical)?.as_ref()?;
        (device.id == model
            && !self.physical.contains_key(&collection)
            && !self.physical.contains_key(&interface))
        .then_some((physical, interface))
    }

    fn endpoint(
        &mut self,
        mut node: u32,
        flow: Flow,
        root: u32,
        parent: impl Fn(u32) -> Option<u32>,
    ) -> bool {
        // A changing or malformed PnP graph must not block discovery. A path
        // that cannot be proven makes endpoint counts unknown, not zero.
        for _ in 0..64 {
            if let Some(owner) = self.physical.get_mut(&node) {
                if let Some(counts) = owner.as_mut().and_then(|device| device.endpoints.as_mut()) {
                    match flow {
                        Flow::Playback => counts.playback += 1,
                        Flow::Capture => counts.capture += 1,
                    }
                }
                return true;
            }
            if node == root {
                return true;
            }
            let Some(next) = parent(node) else {
                return false;
            };
            node = next;
        }
        false
    }

    fn finish(self, endpoints_known: bool) -> Vec<UsbDevice> {
        self.physical
            .into_values()
            .flatten()
            .map(|mut device| {
                if !endpoints_known {
                    device.endpoints = None;
                }
                device
            })
            .collect()
    }
}

#[cfg(any(windows, test, feature = "core-audio"))]
pub(crate) fn physical_usb_model(id: &str) -> Option<UsbId> {
    if id.len() != 21
        || !id.get(..8)?.eq_ignore_ascii_case(r"USB\VID_")
        || !id.get(12..17)?.eq_ignore_ascii_case("&PID_")
    {
        return None;
    }
    let hex = |part: &str| {
        part.bytes()
            .all(|byte| byte.is_ascii_hexdigit())
            .then(|| u16::from_str_radix(part, 16).ok())
            .flatten()
    };
    let (vid, pid) = (hex(id.get(8..12)?)?, hex(id.get(17..21)?)?);
    (vid != 0).then_some(UsbId { vid, pid })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SONY: UsbId = UsbId {
        vid: 0x054c,
        pid: 0x0fc0,
    };

    #[test]
    fn recommendation_models_use_physical_usb_ids_even_without_an_installed_plugin() {
        let mut inventory = Inventory::new(&[SONY]);
        inventory.usb(1, [r"USB\VID_054C&PID_0FC0"]);
        inventory.usb(2, [r"usb\vid_a1b2&pid_0001"]);
        inventory.usb(3, [r"USB\VID_A1B2&PID_0001"]);
        inventory.usb(4, [r"USB\VID_A1B2&PID_0002&MI_00"]);
        inventory.usb(5, [r"USB\VID_0000&PID_0001"]);
        assert_eq!(
            inventory.model_ids(),
            [
                SONY,
                UsbId {
                    vid: 0xa1b2,
                    pid: 1
                }
            ]
        );
    }

    #[test]
    fn pnp_connection_evidence_tracks_same_node_reconnections_and_requires_all_members() {
        let mut inventory = Inventory::new(&[SONY]);
        inventory.usb(20, [r"USB\VID_054C&PID_0FC0"]);
        inventory.usb(10, [r"USB\VID_054C&PID_0FC0"]);
        inventory.usb(30, [r"USB\VID_054C&PID_0FC1"]);
        let initial = inventory.presence(&[SONY], Some([10, 20]), |node| match node {
            10 => Some(500),
            20 => Some(502),
            _ => panic!("nonmatching device cannot contribute to the epoch"),
        });
        assert_eq!(initial[0].count, 2);
        let initial = initial[0].evidence.as_ref().unwrap();
        assert_eq!(initial.arrivals, [(10, 500), (20, 502)]);

        let replacement = inventory.presence(&[SONY], Some([10, 20]), |node| match node {
            10 => Some(510),
            20 => Some(502),
            _ => unreachable!(),
        });
        assert_eq!(replacement[0].count, 2);
        assert_eq!(
            replacement[0].evidence.as_ref().unwrap().arrivals,
            [(10, 510), (20, 502)]
        );

        for partial in [
            inventory.presence(&[SONY], Some([10, 20]), |node| (node == 20).then_some(502)),
            inventory.presence(&[SONY], None, |_| Some(500)),
        ] {
            assert_eq!(partial[0].count, 2);
            assert!(partial[0].evidence.is_none());
        }

        for node in 100..=100 + MAX_CONNECTION_EVIDENCE_DEVICES as u32 {
            inventory.usb(node, [r"USB\VID_054C&PID_0FC0"]);
        }
        let large = inventory.presence(&[SONY], Some([10, 20]), |_| Some(500));
        assert_eq!(large[0].count, MAX_CONNECTION_EVIDENCE_DEVICES + 3);
        assert!(large[0].evidence.is_none());
    }

    #[test]
    fn composite_interfaces_do_not_inflate_single_and_dual_device_presence() {
        let models = [SONY, SONY];
        let mut inventory = Inventory::new(&models);
        inventory.usb(10, [r"USB\VID_054C&PID_0FC0"]);
        inventory.usb(11, [r"USB\VID_054C&PID_0FC0&MI_00"]);
        inventory.usb(12, [r"HID\VID_054C&PID_0FC0&MI_00"]);
        inventory.usb(13, [r"USB\VID_054C&PID_0FC0&MI_01"]);
        let counts = |inventory: &Inventory| {
            inventory
                .presence(&models, None, |_| None)
                .into_iter()
                .map(|presence| presence.count)
                .collect::<Vec<_>>()
        };
        assert_eq!(counts(&inventory), [1, 1]);

        inventory.usb(20, [r"USB\VID_054C&PID_0FC0"]);
        inventory.usb(21, [r"USB\VID_054C&PID_0FC0&MI_00"]);
        assert_eq!(counts(&inventory), [2, 2]);
    }

    #[test]
    fn hid_collections_attach_to_each_exact_physical_usb_owner() {
        let model = UsbId {
            vid: 0x3302,
            pid: 0x4322,
        };
        let mut inventory = Inventory::new(&[model]);
        inventory.usb(10, [r"USB\VID_3302&PID_4322"]);
        inventory.usb(20, [r"USB\VID_3302&PID_4322"]);
        inventory.usb(30, [r"USB\VID_3302&PID_0000"]);
        let parent = |node| match node {
            12 | 15 => Some(11),
            11 | 30 => Some(10),
            22 => Some(21),
            21 => Some(20),
            32 => Some(31),
            31 => Some(30),
            18 => Some(10),
            _ => None,
        };
        for (node, expected) in [
            (12, Some((10, 11))),
            (22, Some((20, 21))),
            (32, None),
            (18, None),
            (99, None),
        ] {
            assert_eq!(inventory.composite_hid_owner(node, model, parent), expected);
        }

        let changed = |node| if node == 11 { None } else { parent(node) };
        assert_eq!(inventory.composite_hid_owner(15, model, changed), None,);
    }

    #[test]
    fn only_the_exact_physical_product_is_offered() {
        let mut inventory = Inventory::new(&[SONY]);
        inventory.usb(1, [r"USB\VID_054C&PID_0FC1"]);
        inventory.usb(2, [r"USB\VID_054C&PID_0FC0&MI_00"]);
        inventory.usb(3, ["INZONE H6 Air"]);
        inventory.usb(4, [r"HID\VID_054C&PID_0FC0"]);
        inventory.usb(5, [r"USB\VID_054C&PID_0FC00"]);
        inventory.usb(6, [r"usb\vid_054c&pid_0fc0"]);
        assert_eq!(
            inventory.finish(true),
            vec![UsbDevice {
                id: SONY,
                endpoints: Some(AudioEndpoints::default()),
            }],
        );
    }

    #[test]
    fn endpoints_belong_to_the_nearest_physical_device_not_the_product_family() {
        let mut inventory = Inventory::new(&[SONY]);
        inventory.usb(10, [r"USB\VID_054C&PID_0FC0"]);
        inventory.usb(20, [r"USB\VID_054C&PID_0FC0"]);
        inventory.usb(30, [r"USB\VID_054C&PID_0000"]);
        let parent = |node| match node {
            12 => Some(11),
            11 | 30 => Some(10),
            22 => Some(21),
            21 => Some(20),
            31 => Some(30),
            _ => None,
        };
        assert!(inventory.endpoint(12, Flow::Capture, 0, parent));
        assert!(inventory.endpoint(22, Flow::Playback, 0, parent));
        assert!(inventory.endpoint(31, Flow::Playback, 0, parent));
        let counts: Vec<_> = inventory
            .finish(true)
            .into_iter()
            .map(|d| d.endpoints.unwrap())
            .collect();
        assert_eq!(
            counts,
            vec![
                AudioEndpoints {
                    playback: 0,
                    capture: 1
                },
                AudioEndpoints {
                    playback: 1,
                    capture: 0
                },
            ]
        );
    }
}
