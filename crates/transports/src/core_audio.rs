//! Topology-proven USB audio endpoint volume and mute control.
//!
//! Per ADR 0001, this module NEVER looks up or falls back to the system default
//! audio endpoint, and NEVER opens, captures, renders, or forwards audio streams.

use std::fmt;

use rigpanel_devices::{UsbId, physical_usb_model};

/// Maximum PnP parent hops when proving USB ancestry for an audio endpoint.
pub const MAX_TOPOLOGY_WALK_HOPS: usize = 64;

/// Default tolerance when comparing scalar CoreAudio volume readback values.
pub const VOLUME_READBACK_EPSILON: f32 = 0.005;

/// Audio endpoint direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioEndpointFlow {
    Render,
    Capture,
}

/// Target selector for endpoint resolution. Default-endpoint targets are
/// always rejected rather than falling back silently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreAudioTarget {
    ProvenUsb {
        model: UsbId,
        flow: AudioEndpointFlow,
    },
    DefaultEndpoint {
        flow: AudioEndpointFlow,
    },
}

/// Candidate endpoint yielded by enumerating active endpoints.
#[derive(Clone, PartialEq, Eq)]
pub struct CoreAudioEndpointCandidate {
    pub endpoint_id: String,
    pub instance_id: Option<String>,
    pub is_default_fallback: bool,
}

impl fmt::Debug for CoreAudioEndpointCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoreAudioEndpointCandidate")
            .field("endpoint_id", &"<redacted>")
            .field("has_instance_id", &self.instance_id.is_some())
            .field("is_default_fallback", &self.is_default_fallback)
            .finish()
    }
}

/// An endpoint whose PnP DevInst ancestry has been proven to belong to `usb`.
#[derive(Clone, PartialEq, Eq)]
pub struct CoreAudioEndpoint {
    pub flow: AudioEndpointFlow,
    pub usb: UsbId,
    pub dev_inst: u32,
    endpoint_id: String,
}

impl CoreAudioEndpoint {
    pub fn new_proven(
        flow: AudioEndpointFlow,
        usb: UsbId,
        dev_inst: u32,
        endpoint_id: String,
    ) -> Self {
        Self {
            flow,
            usb,
            dev_inst,
            endpoint_id,
        }
    }

    pub fn endpoint_id(&self) -> &str {
        &self.endpoint_id
    }
}

impl fmt::Debug for CoreAudioEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoreAudioEndpoint")
            .field("flow", &self.flow)
            .field("usb", &self.usb)
            .field("dev_inst", &self.dev_inst)
            .field("endpoint_id", &"<redacted>")
            .finish()
    }
}

/// Read-only snapshot of an endpoint's scalar volume (`0.0..=1.0`) and mute state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoreAudioEndpointState {
    pub volume: f32,
    pub mute: bool,
}

/// CoreAudio control error without exposing raw PnP instance strings or paths.
#[derive(Clone, Debug, PartialEq)]
pub enum CoreAudioError {
    UnsupportedPlatform,
    DefaultEndpointForbidden,
    EndpointNotFound,
    AmbiguousEndpoint { count: usize },
    TopologyUnproven,
    InvalidVolume(f32),
    VolumeReadbackMismatch { expected: f32, actual: f32 },
    MuteReadbackMismatch { expected: bool, actual: bool },
    Windows { operation: &'static str, code: i32 },
}

impl fmt::Display for CoreAudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("CoreAudio control requires Windows"),
            Self::DefaultEndpointForbidden => {
                f.write_str("default audio endpoint lookup or fallback is forbidden")
            }
            Self::EndpointNotFound => f.write_str("no topology-proven USB audio endpoint found"),
            Self::AmbiguousEndpoint { count } => {
                write!(
                    f,
                    "multiple ({count}) topology-proven USB audio endpoints matched"
                )
            }
            Self::TopologyUnproven => f.write_str("audio endpoint PnP USB ancestry is unproven"),
            Self::InvalidVolume(value) => {
                write!(
                    f,
                    "volume scalar must be finite and within 0.0..=1.0, got {value}"
                )
            }
            Self::VolumeReadbackMismatch { expected, actual } => {
                write!(
                    f,
                    "volume readback mismatch: expected {expected:.4}, got {actual:.4}"
                )
            }
            Self::MuteReadbackMismatch { expected, actual } => {
                write!(
                    f,
                    "mute readback mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Windows { operation, code } => {
                write!(f, "{operation}: Windows status {code:#x}")
            }
        }
    }
}

impl std::error::Error for CoreAudioError {}

/// Abstraction over endpoint enumeration, PnP ancestry walk, and scalar volume/mute
/// control so topology resolution and readback verification are unit-testable.
pub trait CoreAudioPort {
    fn list_active_endpoints(
        &self,
        flow: AudioEndpointFlow,
    ) -> Result<Vec<CoreAudioEndpointCandidate>, CoreAudioError>;
    fn locate_devinst(&self, instance_id: &str) -> Option<u32>;
    fn parent_devinst(&self, devinst: u32) -> Option<u32>;
    fn hardware_ids(&self, devinst: u32) -> Vec<String>;
    fn get_volume(&self, endpoint_id: &str) -> Result<f32, CoreAudioError>;
    fn set_volume(&self, endpoint_id: &str, volume: f32) -> Result<(), CoreAudioError>;
    fn get_mute(&self, endpoint_id: &str) -> Result<bool, CoreAudioError>;
    fn set_mute(&self, endpoint_id: &str, mute: bool) -> Result<(), CoreAudioError>;
}

/// Reject any volume scalar outside finite `0.0..=1.0`.
pub fn validate_volume(volume: f32) -> Result<f32, CoreAudioError> {
    if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
        return Err(CoreAudioError::InvalidVolume(volume));
    }
    Ok(volume)
}

/// Walk PnP ancestors from `start` until reaching the nearest physical USB node.
/// Composite interface nodes (`&MI_xx`) do not terminate the walk; an unmatched
/// physical USB node stops the walk so endpoints never cross physical devices.
pub fn nearest_physical_usb(port: &impl CoreAudioPort, mut node: u32) -> Option<(u32, UsbId)> {
    for _ in 0..MAX_TOPOLOGY_WALK_HOPS {
        if let Some(usb) = port
            .hardware_ids(node)
            .iter()
            .find_map(|id| physical_usb_model(id))
        {
            return Some((node, usb));
        }
        node = port.parent_devinst(node)?;
    }
    None
}

/// Enumerate active endpoints whose PnP ancestry resolves to the exact `model`.
pub fn resolve_proven_endpoints(
    port: &impl CoreAudioPort,
    model: UsbId,
    flow: AudioEndpointFlow,
) -> Result<Vec<CoreAudioEndpoint>, CoreAudioError> {
    let candidates = port.list_active_endpoints(flow)?;
    let mut matched = Vec::new();
    for candidate in candidates {
        if candidate.is_default_fallback {
            return Err(CoreAudioError::DefaultEndpointForbidden);
        }
        let Some(instance_id) = candidate.instance_id.as_deref() else {
            continue;
        };
        let Some(dev_inst) = port.locate_devinst(instance_id) else {
            continue;
        };
        let Some((_usb_node, owner)) = nearest_physical_usb(port, dev_inst) else {
            continue;
        };
        if owner == model {
            matched.push(CoreAudioEndpoint::new_proven(
                flow,
                owner,
                dev_inst,
                candidate.endpoint_id,
            ));
        }
    }
    Ok(matched)
}

/// Resolve a single unambiguous target endpoint. Rejects default-endpoint targets.
pub fn resolve_target_endpoint(
    port: &impl CoreAudioPort,
    target: CoreAudioTarget,
) -> Result<CoreAudioEndpoint, CoreAudioError> {
    let (model, flow) = match target {
        CoreAudioTarget::DefaultEndpoint { .. } => {
            return Err(CoreAudioError::DefaultEndpointForbidden);
        }
        CoreAudioTarget::ProvenUsb { model, flow } => (model, flow),
    };
    let mut found = resolve_proven_endpoints(port, model, flow)?;
    match found.len() {
        0 => Err(CoreAudioError::EndpointNotFound),
        1 => Ok(found.pop().expect("len checked as 1")),
        count => Err(CoreAudioError::AmbiguousEndpoint { count }),
    }
}

/// Re-verify that an existing endpoint still maps to its recorded physical USB ID.
pub fn verify_endpoint_topology(
    port: &impl CoreAudioPort,
    endpoint: &CoreAudioEndpoint,
) -> Result<(), CoreAudioError> {
    let candidates = port.list_active_endpoints(endpoint.flow)?;
    let Some(candidate) = candidates
        .into_iter()
        .find(|item| item.endpoint_id == endpoint.endpoint_id)
    else {
        return Err(CoreAudioError::EndpointNotFound);
    };
    if candidate.is_default_fallback {
        return Err(CoreAudioError::DefaultEndpointForbidden);
    }
    let instance_id = candidate
        .instance_id
        .as_deref()
        .ok_or(CoreAudioError::TopologyUnproven)?;
    let dev_inst = port
        .locate_devinst(instance_id)
        .ok_or(CoreAudioError::TopologyUnproven)?;
    let (_usb_node, owner) =
        nearest_physical_usb(port, dev_inst).ok_or(CoreAudioError::TopologyUnproven)?;
    if owner != endpoint.usb || dev_inst != endpoint.dev_inst {
        return Err(CoreAudioError::TopologyUnproven);
    }
    Ok(())
}

/// Read validated scalar volume and mute state from a topology-proven endpoint.
pub fn read_endpoint_state(
    port: &impl CoreAudioPort,
    endpoint: &CoreAudioEndpoint,
) -> Result<CoreAudioEndpointState, CoreAudioError> {
    verify_endpoint_topology(port, endpoint)?;
    let volume = validate_volume(port.get_volume(endpoint.endpoint_id())?)?;
    let mute = port.get_mute(endpoint.endpoint_id())?;
    Ok(CoreAudioEndpointState { volume, mute })
}

/// Set scalar volume (`0.0..=1.0`) and verify the readback matches within `epsilon`.
pub fn write_volume_verified(
    port: &impl CoreAudioPort,
    endpoint: &CoreAudioEndpoint,
    volume: f32,
    epsilon: f32,
) -> Result<f32, CoreAudioError> {
    let target = validate_volume(volume)?;
    let tolerance = if epsilon.is_finite() && epsilon >= 0.0 {
        epsilon
    } else {
        VOLUME_READBACK_EPSILON
    };
    verify_endpoint_topology(port, endpoint)?;
    port.set_volume(endpoint.endpoint_id(), target)?;
    let actual = validate_volume(port.get_volume(endpoint.endpoint_id())?)?;
    if (actual - target).abs() > tolerance {
        return Err(CoreAudioError::VolumeReadbackMismatch {
            expected: target,
            actual,
        });
    }
    Ok(actual)
}

/// Set mute state and verify the readback matches exactly.
pub fn write_mute_verified(
    port: &impl CoreAudioPort,
    endpoint: &CoreAudioEndpoint,
    mute: bool,
) -> Result<bool, CoreAudioError> {
    verify_endpoint_topology(port, endpoint)?;
    port.set_mute(endpoint.endpoint_id(), mute)?;
    let actual = port.get_mute(endpoint.endpoint_id())?;
    if actual != mute {
        return Err(CoreAudioError::MuteReadbackMismatch {
            expected: mute,
            actual,
        });
    }
    Ok(actual)
}

/// Resolve all topology-proven active audio endpoints for `model` and `flow` on Windows.
pub fn resolve_usb_audio_endpoints(
    model: UsbId,
    flow: AudioEndpointFlow,
) -> Result<Vec<CoreAudioEndpoint>, CoreAudioError> {
    #[cfg(windows)]
    {
        crate::windows::resolve_usb_audio_endpoints(model, flow)
    }
    #[cfg(not(windows))]
    {
        let _ = (model, flow);
        Err(CoreAudioError::UnsupportedPlatform)
    }
}

/// Resolve the unique topology-proven active endpoint for `target` on Windows.
pub fn resolve_usb_audio_endpoint(
    target: CoreAudioTarget,
) -> Result<CoreAudioEndpoint, CoreAudioError> {
    if matches!(target, CoreAudioTarget::DefaultEndpoint { .. }) {
        return Err(CoreAudioError::DefaultEndpointForbidden);
    }
    #[cfg(windows)]
    {
        crate::windows::resolve_usb_audio_endpoint(target)
    }
    #[cfg(not(windows))]
    {
        Err(CoreAudioError::UnsupportedPlatform)
    }
}

/// Read scalar volume and mute state from a topology-proven USB endpoint on Windows.
pub fn read_usb_audio_state(
    endpoint: &CoreAudioEndpoint,
) -> Result<CoreAudioEndpointState, CoreAudioError> {
    #[cfg(windows)]
    {
        crate::windows::read_usb_audio_state(endpoint)
    }
    #[cfg(not(windows))]
    {
        let _ = endpoint;
        Err(CoreAudioError::UnsupportedPlatform)
    }
}

/// Write and readback-verify scalar volume (`0.0..=1.0`) on a topology-proven endpoint.
pub fn set_usb_audio_volume(
    endpoint: &CoreAudioEndpoint,
    volume: f32,
) -> Result<f32, CoreAudioError> {
    let target = validate_volume(volume)?;
    #[cfg(windows)]
    {
        crate::windows::set_usb_audio_volume(endpoint, target)
    }
    #[cfg(not(windows))]
    {
        let _ = endpoint;
        Err(CoreAudioError::UnsupportedPlatform)
    }
}

/// Write and readback-verify mute state on a topology-proven endpoint.
pub fn set_usb_audio_mute(
    endpoint: &CoreAudioEndpoint,
    mute: bool,
) -> Result<bool, CoreAudioError> {
    #[cfg(windows)]
    {
        crate::windows::set_usb_audio_mute(endpoint, mute)
    }
    #[cfg(not(windows))]
    {
        let _ = (endpoint, mute);
        Err(CoreAudioError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    const DAC: UsbId = UsbId {
        vid: 0x054c,
        pid: 0x0fc0,
    };
    const OTHER: UsbId = UsbId {
        vid: 0x1234,
        pid: 0x5678,
    };

    struct SyntheticPort {
        endpoints: Vec<CoreAudioEndpointCandidate>,
        devinsts: BTreeMap<String, u32>,
        parents: BTreeMap<u32, u32>,
        hw_ids: BTreeMap<u32, Vec<String>>,
        volumes: RefCell<BTreeMap<String, f32>>,
        mutes: RefCell<BTreeMap<String, bool>>,
        override_readback_volume: Option<f32>,
        override_readback_mute: Option<bool>,
    }

    impl SyntheticPort {
        fn with_single_dac() -> Self {
            let mut devinsts = BTreeMap::new();
            devinsts.insert(r"SWD\MMDEVAPI\EP1".into(), 30);
            devinsts.insert(r"SWD\MMDEVAPI\EP2".into(), 40);

            let mut parents = BTreeMap::new();
            // EP1 -> composite interface -> DAC physical USB
            parents.insert(30, 20);
            parents.insert(20, 10);
            // EP2 -> composite interface -> OTHER physical USB
            parents.insert(40, 25);
            parents.insert(25, 15);

            let mut hw_ids = BTreeMap::new();
            hw_ids.insert(10, vec![r"USB\VID_054C&PID_0FC0".into()]);
            hw_ids.insert(20, vec![r"USB\VID_054C&PID_0FC0&MI_00".into()]);
            hw_ids.insert(15, vec![r"USB\VID_1234&PID_5678".into()]);
            hw_ids.insert(25, vec![r"USB\VID_1234&PID_5678&MI_00".into()]);

            let mut volumes = BTreeMap::new();
            volumes.insert("ep1".into(), 0.40);
            volumes.insert("ep2".into(), 0.80);
            let mut mutes = BTreeMap::new();
            mutes.insert("ep1".into(), false);
            mutes.insert("ep2".into(), true);

            Self {
                endpoints: vec![
                    CoreAudioEndpointCandidate {
                        endpoint_id: "ep1".into(),
                        instance_id: Some(r"SWD\MMDEVAPI\EP1".into()),
                        is_default_fallback: false,
                    },
                    CoreAudioEndpointCandidate {
                        endpoint_id: "ep2".into(),
                        instance_id: Some(r"SWD\MMDEVAPI\EP2".into()),
                        is_default_fallback: false,
                    },
                ],
                devinsts,
                parents,
                hw_ids,
                volumes: RefCell::new(volumes),
                mutes: RefCell::new(mutes),
                override_readback_volume: None,
                override_readback_mute: None,
            }
        }
    }

    impl CoreAudioPort for SyntheticPort {
        fn list_active_endpoints(
            &self,
            _flow: AudioEndpointFlow,
        ) -> Result<Vec<CoreAudioEndpointCandidate>, CoreAudioError> {
            Ok(self.endpoints.clone())
        }

        fn locate_devinst(&self, instance_id: &str) -> Option<u32> {
            self.devinsts.get(instance_id).copied()
        }

        fn parent_devinst(&self, devinst: u32) -> Option<u32> {
            self.parents.get(&devinst).copied()
        }

        fn hardware_ids(&self, devinst: u32) -> Vec<String> {
            self.hw_ids.get(&devinst).cloned().unwrap_or_default()
        }

        fn get_volume(&self, endpoint_id: &str) -> Result<f32, CoreAudioError> {
            if let Some(forced) = self.override_readback_volume {
                return Ok(forced);
            }
            self.volumes
                .borrow()
                .get(endpoint_id)
                .copied()
                .ok_or(CoreAudioError::EndpointNotFound)
        }

        fn set_volume(&self, endpoint_id: &str, volume: f32) -> Result<(), CoreAudioError> {
            self.volumes.borrow_mut().insert(endpoint_id.into(), volume);
            Ok(())
        }

        fn get_mute(&self, endpoint_id: &str) -> Result<bool, CoreAudioError> {
            if let Some(forced) = self.override_readback_mute {
                return Ok(forced);
            }
            self.mutes
                .borrow()
                .get(endpoint_id)
                .copied()
                .ok_or(CoreAudioError::EndpointNotFound)
        }

        fn set_mute(&self, endpoint_id: &str, mute: bool) -> Result<(), CoreAudioError> {
            self.mutes.borrow_mut().insert(endpoint_id.into(), mute);
            Ok(())
        }
    }

    #[test]
    fn default_endpoint_target_and_fallback_candidates_are_rejected() {
        let mut port = SyntheticPort::with_single_dac();
        assert_eq!(
            resolve_target_endpoint(
                &port,
                CoreAudioTarget::DefaultEndpoint {
                    flow: AudioEndpointFlow::Render,
                },
            ),
            Err(CoreAudioError::DefaultEndpointForbidden)
        );
        assert_eq!(
            resolve_usb_audio_endpoint(CoreAudioTarget::DefaultEndpoint {
                flow: AudioEndpointFlow::Capture,
            }),
            Err(CoreAudioError::DefaultEndpointForbidden)
        );

        port.endpoints.push(CoreAudioEndpointCandidate {
            endpoint_id: "fallback".into(),
            instance_id: Some(r"SWD\MMDEVAPI\EP1".into()),
            is_default_fallback: true,
        });
        assert_eq!(
            resolve_target_endpoint(
                &port,
                CoreAudioTarget::ProvenUsb {
                    model: DAC,
                    flow: AudioEndpointFlow::Render,
                },
            ),
            Err(CoreAudioError::DefaultEndpointForbidden)
        );
    }

    #[test]
    fn topology_walk_matches_exact_nearest_physical_usb_device() {
        let mut port = SyntheticPort::with_single_dac();
        let ep = resolve_target_endpoint(
            &port,
            CoreAudioTarget::ProvenUsb {
                model: DAC,
                flow: AudioEndpointFlow::Render,
            },
        )
        .unwrap();
        assert_eq!(ep.usb, DAC);
        assert_eq!(ep.endpoint_id(), "ep1");

        // Nested child physical USB device must block ancestry attribution to upstream DAC.
        port.parents.insert(15, 10);
        let other_ep = resolve_target_endpoint(
            &port,
            CoreAudioTarget::ProvenUsb {
                model: OTHER,
                flow: AudioEndpointFlow::Render,
            },
        )
        .unwrap();
        assert_eq!(other_ep.endpoint_id(), "ep2");
        let dac_matches = resolve_proven_endpoints(&port, DAC, AudioEndpointFlow::Render).unwrap();
        assert_eq!(dac_matches.len(), 1);
        assert_eq!(dac_matches[0].endpoint_id(), "ep1");
    }

    #[test]
    fn out_of_range_and_non_finite_volumes_are_rejected_without_writing() {
        let port = SyntheticPort::with_single_dac();
        let ep = resolve_target_endpoint(
            &port,
            CoreAudioTarget::ProvenUsb {
                model: DAC,
                flow: AudioEndpointFlow::Render,
            },
        )
        .unwrap();

        for bad in [-0.01, 1.01, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let err = write_volume_verified(&port, &ep, bad, VOLUME_READBACK_EPSILON).unwrap_err();
            assert!(matches!(err, CoreAudioError::InvalidVolume(_)));
        }
        assert_eq!(*port.volumes.borrow().get("ep1").unwrap(), 0.40);
    }

    #[test]
    fn volume_and_mute_readback_mismatches_are_detected() {
        let mut port = SyntheticPort::with_single_dac();
        let ep = resolve_target_endpoint(
            &port,
            CoreAudioTarget::ProvenUsb {
                model: DAC,
                flow: AudioEndpointFlow::Render,
            },
        )
        .unwrap();

        assert_eq!(
            write_volume_verified(&port, &ep, 0.75, VOLUME_READBACK_EPSILON),
            Ok(0.75)
        );
        assert_eq!(write_mute_verified(&port, &ep, true), Ok(true));

        port.override_readback_volume = Some(0.20);
        assert_eq!(
            write_volume_verified(&port, &ep, 0.75, VOLUME_READBACK_EPSILON),
            Err(CoreAudioError::VolumeReadbackMismatch {
                expected: 0.75,
                actual: 0.20,
            })
        );

        port.override_readback_volume = None;
        port.override_readback_mute = Some(false);
        assert_eq!(
            write_mute_verified(&port, &ep, true),
            Err(CoreAudioError::MuteReadbackMismatch {
                expected: true,
                actual: false,
            })
        );
    }

    #[test]
    fn ambiguous_endpoints_and_missing_instance_ids_never_guess() {
        let mut port = SyntheticPort::with_single_dac();
        port.endpoints[1].instance_id = None;
        assert_eq!(
            resolve_target_endpoint(
                &port,
                CoreAudioTarget::ProvenUsb {
                    model: OTHER,
                    flow: AudioEndpointFlow::Render,
                },
            ),
            Err(CoreAudioError::EndpointNotFound)
        );

        port.endpoints[1].instance_id = Some(r"SWD\MMDEVAPI\EP1".into());
        assert_eq!(
            resolve_target_endpoint(
                &port,
                CoreAudioTarget::ProvenUsb {
                    model: DAC,
                    flow: AudioEndpointFlow::Render,
                },
            ),
            Err(CoreAudioError::AmbiguousEndpoint { count: 2 })
        );
    }
}
