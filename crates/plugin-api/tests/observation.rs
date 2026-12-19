use rigpanel_plugin_api::{
    AtomicUnit, CapabilityDescriptor, CapabilityError, CapabilityId, DescriptorView,
    ENDPOINT_COUNTS, EvidenceRef, FIRMWARE_VERSION, Inspection, Observation, ObservedState,
    ReadbackRule, Reason, TargetRole,
};

const ENDPOINTS: CapabilityId = CapabilityId::AudioEndpointInventory;
const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;
const DESCRIPTORS: &[CapabilityDescriptor] = &[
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
];

#[test]
fn firmware_readback_distinguishes_an_unknown_version_from_a_disconnected_device() {
    let validate = |capability, result| {
        let descriptor = DESCRIPTORS
            .iter()
            .find(|descriptor| descriptor.id == capability)
            .map(DescriptorView::from)
            .unwrap();
        Inspection {
            total: 1,
            observations: vec![ObservedState {
                capability,
                selector: None,
                result,
            }],
        }
        .validate_descriptor(descriptor, capability)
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
