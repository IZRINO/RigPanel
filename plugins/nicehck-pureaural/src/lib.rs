//! NICEHCK PureAural protocol adapter.

mod ttgk;

use rigpanel_devices::{HidCollection, HidQueryError, query_hid};
use rigpanel_plugin_api::{
    AtomicUnit, BundledControl, BundledPlugin, CapabilityDescriptor, CapabilityError, CapabilityId,
    CapabilityManifest, Connection, DeviceCategory, EvidenceRef, FIRMWARE_VERSION, GrantClass,
    Inspection, MAX_DISPLAY_DEVICES, MatchRule, Observation, ObservedState, Operation, PowerSource,
    ReadbackRule, Reason, TargetRole, Unit, UsbId, ValueSpec,
};
use std::time::Duration;

mod control;
pub use control::open_control;
pub mod shareable;
pub const EQ_SAMPLE_RATE_HZ: u32 = ttgk::SAMPLE_RATE_HZ;

const VERSION: CapabilityId = CapabilityId::DeviceFirmwareVersion;
const USB: UsbId = UsbId {
    vid: 0x3302,
    pid: 0x4322,
};
// Verified on the PureAural sample. Includes the Windows report ID byte.
const CONTROL: HidCollection = HidCollection {
    interface_number: 0,
    usage_page: 0x000c,
    usage: 1,
    input_report_bytes: ttgk::INPUT_REPORT_BYTES,
    output_report_bytes: 64,
    input_report_id: ttgk::REPORT_ID,
    output_report_id: ttgk::REPORT_ID,
};

const EVIDENCE: EvidenceRef = EvidenceRef("docs/research/nicehck-pureaural.md");
const READ_ADJUST: &[(Operation, GrantClass)] = &[
    (Operation::Read, GrantClass::Inspect),
    (Operation::Write, GrantClass::Adjust),
];
const READ_ONBOARD: &[(Operation, GrantClass)] = &[
    (Operation::Read, GrantClass::Inspect),
    (Operation::Write, GrantClass::Onboard),
];

// Fixed meaning of the existing v2 grant filenames.
const V2_SCOPES: &[(CapabilityId, GrantClass)] = &[
    (CapabilityId::AudioDeviceVolume, GrantClass::Adjust),
    (CapabilityId::AudioOutputGain, GrantClass::Adjust),
    (CapabilityId::AudioAmplifierMode, GrantClass::Adjust),
    (CapabilityId::AudioDigitalFilter, GrantClass::Adjust),
    (CapabilityId::AudioMicGain, GrantClass::Adjust),
    (CapabilityId::AudioChannelBalance, GrantClass::Adjust),
    (CapabilityId::AudioPeq, GrantClass::Onboard),
];

const fn control_descriptor(
    id: CapabilityId,
    value: ValueSpec,
    access: &'static [(Operation, GrantClass)],
) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id,
        scope: TargetRole::PhysicalDevice,
        value,
        access,
        atomic_unit: AtomicUnit::PhysicalDevice,
        readback: ReadbackRule::Exact,
        evidence: EVIDENCE,
    }
}

const fn integers(unit: Unit, min: i64, max: i64) -> ValueSpec {
    ValueSpec::Integer {
        unit,
        min,
        max,
        step: 1,
    }
}

pub const PLUGIN: BundledPlugin = BundledPlugin::new(
    CapabilityManifest {
        plugin_id: "nicehck.pureaural",
        short_name: "PureAural",
        device: "NICEHCK PureAural",
        category: DeviceCategory::DacAmp,
        power_source: PowerSource::WiredOnly,
        image_asset: None,
        matches: MatchRule {
            usb: USB,
            connection: Connection::UsbTypeC,
        },
        schema_version: 1,
        grant_version: 1,
        capabilities: &[
            control_descriptor(
                VERSION,
                FIRMWARE_VERSION,
                &[(Operation::Read, GrantClass::Inspect)],
            ),
            control_descriptor(
                CapabilityId::AudioDeviceVolume,
                integers(Unit::Percent, 0, 100),
                READ_ADJUST,
            ),
            control_descriptor(
                CapabilityId::AudioOutputGain,
                ValueSpec::Choice(&["low", "medium", "high"]),
                READ_ADJUST,
            ),
            control_descriptor(
                CapabilityId::AudioAmplifierMode,
                ValueSpec::Choice(&["class_h", "class_ab"]),
                READ_ADJUST,
            ),
            control_descriptor(
                CapabilityId::AudioDigitalFilter,
                ValueSpec::Choice(&[
                    "fast_ll",
                    "fast_pc",
                    "slow_ll",
                    "slow_pc",
                    "non_oversampling",
                ]),
                READ_ADJUST,
            ),
            control_descriptor(
                CapabilityId::AudioMicGain,
                ValueSpec::Integer {
                    unit: Unit::HalfDecibel,
                    min: -24,
                    max: 24,
                    step: 3,
                },
                READ_ADJUST,
            ),
            control_descriptor(
                CapabilityId::AudioChannelBalance,
                integers(Unit::Percent, -50, 50),
                READ_ADJUST,
            ),
            control_descriptor(CapabilityId::AudioPeq, ValueSpec::Peq, READ_ONBOARD),
        ],
    },
    VERSION,
    inspect_firmware_version,
)
.with_controls(BundledControl {
    grant_version: 2,
    scopes: V2_SCOPES,
    eq_sample_rate_hz: Some(EQ_SAMPLE_RATE_HZ),
    open: |target, timeout| Ok(Box::new(open_control(target, timeout)?)),
    external_hid: Some(shareable::POLICY),
});

fn inspect_firmware_version() -> Result<Inspection, CapabilityError> {
    let replies = query_hid(
        USB,
        CONTROL,
        &ttgk::VERSION_QUERY,
        ttgk::is_version_reply,
        MAX_DISPLAY_DEVICES,
        Duration::from_secs(3),
    )
    .map_err(|e| match e {
        HidQueryError::UnsupportedPlatform => CapabilityError::UnsupportedPlatform,
        HidQueryError::Timeout => CapabilityError::TimedOut,
        _ => CapabilityError::EnumerationFailed,
    })?;
    if replies.total_devices == 0 {
        return Err(CapabilityError::TargetInvalid);
    }

    Ok(Inspection {
        total: replies.total_devices,
        observations: replies
            .devices
            .into_iter()
            .map(|reply| ObservedState {
                capability: VERSION,
                selector: None,
                result: observe(reply),
            })
            .collect(),
    })
}

fn observe(reply: Result<Vec<u8>, HidQueryError>) -> Observation {
    let reason = match reply {
        Ok(report) => match ttgk::decode_version(&report) {
            Some(version) => return Observation::Known(version.into()),
            None => Reason::InvalidReadback,
        },
        Err(HidQueryError::Disconnected) => return Observation::Unavailable(Reason::Disconnected),
        Err(HidQueryError::NoMatchingCollection) => Reason::ControlCollectionUnverified,
        Err(HidQueryError::AmbiguousCollection) => Reason::ControlCollectionAmbiguous,
        Err(HidQueryError::Timeout) => Reason::NoResponse,
        Err(HidQueryError::InvalidReport) => Reason::InvalidReadback,
        Err(_) => Reason::ReadFailed,
    };
    Observation::Unknown(reason)
}
