//! Only the external inspect rejection wire format remains here.
use rigpanel_plugin_api::{CapabilityError, Inspection};
use rigpanel_plugin_host::MAX_REPLY_BYTES;
use serde::Serialize;

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct Body<T> {
    version: u8,
    report: T,
}

pub(super) fn encode_external(
    result: Result<Inspection, CapabilityError>,
) -> Result<String, CapabilityError> {
    let wire = serde_json::to_string(&result.map(|report| Body { version: 1, report }))
        .map_err(|_| CapabilityError::InvalidResponse)?;
    if wire.len() > MAX_REPLY_BYTES {
        return Err(CapabilityError::ResponseTooLarge);
    }
    Ok(wire)
}
