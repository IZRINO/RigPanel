use rigpanel_devices::UsbDevice;
use rigpanel_plugin_api::{
    AtomicUnit, BundledPlugin, CapabilityDescriptor, CapabilityError, CapabilityId,
    CapabilityManifest, Connection, DeviceCategory, ENDPOINT_COUNTS, EndpointCounts, EvidenceRef,
    GrantClass, Inspection, MAX_DISPLAY_DEVICES, MatchRule, Observation, ObservedState, Operation,
    PowerSource, ReadbackRule, Reason, TargetRole, UsbId,
};

const INVENTORY: CapabilityId = CapabilityId::AudioEndpointInventory;
const USB: UsbId = UsbId {
    vid: 0x054c,
    pid: 0x0fc0,
};
pub const PLUGIN: BundledPlugin = BundledPlugin::new(
    CapabilityManifest {
        plugin_id: "sony.inzone-h6-air",
        short_name: "H6 Air",
        device: "Sony INZONE H6 Air",
        category: DeviceCategory::AudioBox,
        power_source: PowerSource::WiredOnly,
        image_asset: None,
        matches: MatchRule {
            usb: USB,
            connection: Connection::UsbTypeCAudioBox,
        },
        schema_version: 1,
        grant_version: 1,
        capabilities: &[CapabilityDescriptor {
            id: INVENTORY,
            scope: TargetRole::PhysicalDevice,
            value: ENDPOINT_COUNTS,
            access: &[(Operation::Read, GrantClass::Inspect)],
            atomic_unit: AtomicUnit::PhysicalDevice,
            readback: ReadbackRule::Exact,
            evidence: EvidenceRef("docs/research/h6-air.md"),
        }],
    },
    INVENTORY,
    inspect_endpoints,
);

fn inspect_endpoints() -> Result<Inspection, CapabilityError> {
    let boxes =
        rigpanel_devices::discover(&[USB]).map_err(|_| CapabilityError::EnumerationFailed)?;
    observe(&boxes)
}

fn observe(boxes: &[UsbDevice]) -> Result<Inspection, CapabilityError> {
    if boxes.is_empty() {
        return Err(CapabilityError::TargetInvalid);
    }
    let mut observations = Vec::new();
    for device in boxes.iter().take(MAX_DISPLAY_DEVICES) {
        let result = match device.endpoints {
            Some(e) => Observation::Known(
                EndpointCounts {
                    playback: u32::try_from(e.playback)
                        .map_err(|_| CapabilityError::ConstraintViolation)?,
                    capture: u32::try_from(e.capture)
                        .map_err(|_| CapabilityError::ConstraintViolation)?,
                }
                .into(),
            ),
            None => Observation::Unknown(Reason::IncompleteInventory),
        };
        observations.push(ObservedState {
            capability: INVENTORY,
            selector: None,
            result,
        });
    }
    Ok(Inspection {
        total: boxes.len(),
        observations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_devices::AudioEndpoints;

    #[test]
    fn physical_boxes_are_not_merged_or_renumbered_into_device_selectors() {
        let known = UsbDevice {
            id: USB,
            endpoints: Some(AudioEndpoints {
                playback: 0,
                capture: 2,
            }),
        };
        let unknown = UsbDevice {
            id: USB,
            endpoints: None,
        };
        let report = observe(&[known, unknown]).unwrap();
        assert_eq!(report.total, 2);
        assert_eq!(
            report.observations[0].result,
            Observation::Known(
                EndpointCounts {
                    playback: 0,
                    capture: 2
                }
                .into()
            )
        );
        assert_eq!(
            report.observations[1].result,
            Observation::Unknown(Reason::IncompleteInventory)
        );
        assert!(report.observations.iter().all(|s| s.selector.is_none()));
        assert_eq!(observe(&[]), Err(CapabilityError::TargetInvalid));
        let many = observe(&[known; 17]).unwrap();
        assert_eq!((many.total, many.observations.len()), (17, 16));
    }
}
