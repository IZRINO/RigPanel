use rigpanel_plugin_api::{
    AtomicUnit, CapabilityDescriptor, CapabilityError, CapabilityId, CapabilityManifest,
    Connection, DeviceCategory, ENDPOINT_COUNTS, EvidenceRef, FIRMWARE_VERSION, Inspection,
    MatchRule, Observation, ObservedState, PowerSource, ReadbackRule, Reason, TargetRole, UsbId,
};

const ENDPOINTS: CapabilityId = CapabilityId::AudioEndpointInventory;
const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;
const MANIFEST: CapabilityManifest = CapabilityManifest {
    plugin_id: "test.device",
    device: "Test device",
    short_name: "Test",
    category: DeviceCategory::AudioBox,
    power_source: PowerSource::WiredOnly,
    image_asset: None,
    matches: MatchRule {
        usb: UsbId { vid: 0, pid: 0 },
        connection: Connection::Usb,
    },
    schema_version: 1,
    grant_version: 1,
    capabilities: &[
        CapabilityDescriptor {
            id: ENDPOINTS,
            scope: TargetRole::PhysicalDevice,
            value: ENDPOINT_COUNTS,
            access: &[],
            atomic_unit: AtomicUnit::PhysicalDevice,
            readback: ReadbackRule::Exact,
            evidence: EvidenceRef("test"),
        },
        CapabilityDescriptor {
            id: FIRMWARE,
            scope: TargetRole::PhysicalDevice,
            value: FIRMWARE_VERSION,
            access: &[],
            atomic_unit: AtomicUnit::PhysicalDevice,
            readback: ReadbackRule::Exact,
            evidence: EvidenceRef("test"),
        },
    ],
};

#[test]
fn firmware_readback_distinguishes_an_unknown_version_from_a_disconnected_device() {
    let validate = |capability, result| {
        Inspection {
            total: 1,
            observations: vec![ObservedState {
                capability,
                selector: None,
                result,
            }],
        }
        .validate(&MANIFEST, capability)
    };
    for reason in [
        Reason::ControlCollectionUnverified,
        Reason::ControlCollectionAmbiguous,
        Reason::InvalidReadback,
        Reason::NoResponse,
        Reason::ReadFailed,
    ] {
        assert_eq!(validate(FIRMWARE, Observation::Unknown(reason)), Ok(()));
        assert_eq!(
            validate(FIRMWARE, Observation::Unavailable(reason)),
            Err(CapabilityError::InvalidResponse)
        );
        assert_eq!(
            validate(ENDPOINTS, Observation::Unknown(reason)),
            Err(CapabilityError::InvalidResponse)
        );
    }
    assert_eq!(
        validate(FIRMWARE, Observation::Unavailable(Reason::Disconnected)),
        Ok(())
    );
    assert_eq!(
        validate(FIRMWARE, Observation::Unknown(Reason::Disconnected)),
        Err(CapabilityError::InvalidResponse)
    );
    assert_eq!(
        validate(FIRMWARE, Observation::Unknown(Reason::IncompleteInventory)),
        Err(CapabilityError::InvalidResponse)
    );
    assert_eq!(
        validate(ENDPOINTS, Observation::Unknown(Reason::IncompleteInventory)),
        Ok(())
    );
}
