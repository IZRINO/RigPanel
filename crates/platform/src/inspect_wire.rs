//! Only the successful inspect *body* is structured here. RGP1 framing stays in plugin-host.
use rigpanel_plugin_api::{BundledPlugin, CapabilityError, CapabilityId, Inspection, ManifestView};
use rigpanel_plugin_host::MAX_REPLY_BYTES;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body<T> {
    version: u8,
    report: T,
}

const FIRMWARE: CapabilityId = CapabilityId::DeviceFirmwareVersion;
type ExternalReply = Result<Body<Inspection>, CapabilityError>;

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

pub(super) fn decode_external(
    manifest: ManifestView<'_>,
    text: &str,
) -> Result<Inspection, CapabilityError> {
    if text.len() > MAX_REPLY_BYTES {
        return Err(CapabilityError::ResponseTooLarge);
    }
    let response: ExternalReply =
        serde_json::from_str(text).map_err(|_| CapabilityError::InvalidResponse)?;
    if serde_json::to_string(&response).as_deref().ok() != Some(text) {
        return Err(CapabilityError::InvalidResponse);
    }
    let Body { version, report } = response?;
    if version != 1 || report.total != 1 {
        return Err(CapabilityError::InvalidResponse);
    }
    report.validate_view(manifest, FIRMWARE)?;
    Ok(report)
}

pub(super) fn encode(
    plugin: &BundledPlugin,
    report: &Inspection,
) -> Result<String, CapabilityError> {
    report.validate(&plugin.manifest, plugin.inspect_capability)?;
    let text = serde_json::to_string(&Body { version: 1, report })
        .map_err(|_| CapabilityError::InvalidResponse)?;
    if text.len() > MAX_REPLY_BYTES {
        return Err(CapabilityError::ResponseTooLarge);
    }
    Ok(text)
}

pub(super) fn decode(plugin: &BundledPlugin, bytes: &[u8]) -> Result<Inspection, CapabilityError> {
    if bytes.len() > MAX_REPLY_BYTES {
        return Err(CapabilityError::ResponseTooLarge);
    }
    let body: Body<Inspection> =
        serde_json::from_slice(bytes).map_err(|_| CapabilityError::InvalidResponse)?;
    if body.version != 1 {
        return Err(CapabilityError::InvalidResponse);
    }
    // The peer is this executable. Require named records in our deterministic
    // encoding, not Serde's alternative positional-array representation of a struct.
    let canonical = encode(plugin, &body.report).map_err(|_| CapabilityError::InvalidResponse)?;
    if bytes.trim_ascii() != canonical.as_bytes() {
        return Err(CapabilityError::InvalidResponse);
    }
    Ok(body.report)
}
