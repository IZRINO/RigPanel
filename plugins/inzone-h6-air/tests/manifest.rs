use rigpanel_inzone_h6_air::PLUGIN;
use rigpanel_plugin_api::{
    CanonicalPatch, CapabilityError, CapabilityId, GrantClass, Operation, Value,
};

#[test]
fn the_only_declared_operation_is_reading_the_physical_boxes_endpoint_inventory() {
    let manifest = &PLUGIN.manifest;
    assert_eq!(manifest.grant_version, 1);
    assert_eq!(manifest.capabilities.len(), 1);
    assert_eq!(
        manifest.required_grant(CapabilityId::AudioEndpointInventory, Operation::Read),
        Ok(GrantClass::Inspect)
    );
    for (id, error) in [
        (
            CapabilityId::AudioOutputVolume,
            CapabilityError::UnsupportedCapability,
        ),
        (
            CapabilityId::AudioEndpointInventory,
            CapabilityError::UnsupportedOperation,
        ),
    ] {
        let patch = CanonicalPatch {
            capability: id,
            selector: None,
            value: Value::Integer(1),
        };
        assert_eq!(manifest.validate_patch(&patch), Err(error));
    }
}
