//! Discover present USB hardware and perform bounded HID queries.

mod hid;
pub use hid::{HidCollection, HidQueryError, HidQueryResults, HidSession, open_hid, query_hid};

#[cfg(windows)]
mod windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    // A devnode number is transient and never leaves this scan. Unmatched
    // physical devices remain boundaries when following endpoint ancestry.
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

#[cfg(test)]
mod tests {
    use super::*;

    const SONY: UsbId = UsbId {
        vid: 0x054c,
        pid: 0x0fc0,
    };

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
