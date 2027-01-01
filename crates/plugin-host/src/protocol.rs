//! Shared pure wire and grant-verification types exchanged between
//! `rigpanel-platform` and `rigpanel-worker` without pulling Luau, TLS, or
//! image decoders into either wrong side of the boundary.

use rigpanel_plugin_api::{
    BatteryReading, CapabilityError, CapabilityId, CustomSettingKey, CustomValue, ExternalManifest,
    FirmwareVersion, GrantClass, Inspection, Operation, PatchSelector, Setting, SettingKey,
    SettingValue, UsbId, valid_plugin_id,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectTrust {
    DirectHid,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generation {
    package: u64,
    grant: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unavailable: bool,
}

impl Generation {
    pub const fn active(package: u64, grant: u64) -> Self {
        Self {
            package,
            grant,
            unavailable: false,
        }
    }

    pub const fn unavailable(package: u64, grant: u64) -> Self {
        Self {
            package,
            grant,
            unavailable: true,
        }
    }

    pub const fn package(self) -> u64 {
        self.package
    }

    pub const fn grant(self) -> u64 {
        self.grant
    }

    pub const fn is_unavailable(self) -> bool {
        self.unavailable
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryEvidence {
    pub power: [u64; 2],
    pub arrivals: Vec<(u32, u64)>,
}

impl DiscoveryEvidence {
    pub fn matches_hid_target(&self, target: [u64; 8]) -> bool {
        let Ok(owner) = u32::try_from(target[0]) else {
            return false;
        };
        self.valid_for(1)
            && self.arrivals.as_slice() == [(owner, target[1])]
            && self.power == [target[6], target[7]]
    }

    pub fn valid_for(&self, count: usize) -> bool {
        (1..=16).contains(&count)
            && self.arrivals.len() == count
            && self
                .arrivals
                .iter()
                .all(|&(node, stamp)| node != 0 && stamp != 0)
            && self.arrivals.windows(2).all(|pair| pair[0].0 < pair[1].0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPermissions {
    pub read: bool,
    pub adjust: bool,
    pub onboard: bool,
}

impl ControlPermissions {
    /// Do these grants cover every settings operation this device exposes?
    pub fn covers(self, adjust: bool, onboard: bool) -> bool {
        self.read && (!adjust || self.adjust) && (!onboard || self.onboard)
    }

    pub fn permits(self, scope: GrantClass) -> bool {
        match scope {
            GrantClass::Inspect => self.read,
            GrantClass::Adjust => self.read && self.adjust,
            GrantClass::Onboard => self.read && self.onboard,
            GrantClass::SampleMic => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginPermissions {
    pub inspect: bool,
    pub settings: ControlPermissions,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background_battery: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Readback<V> {
    pub value: V,
    pub writable: bool,
    pub context: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchReadback<K, V> {
    pub target: [u64; 8],
    pub readings: Vec<(K, Result<Readback<V>, CapabilityError>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<FirmwareVersion>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatteryReadback {
    pub target: [u64; 8],
    pub reading: BatteryReading,
}

pub mod scoped_wire {
    use super::*;

    pub const VERSION: u8 = 1;
    pub const MAX_INSPECTION_TARGETS: usize = 64;

    #[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub enum Key {
        Standard(CapabilityId),
        Indexed {
            capability: CapabilityId,
            selector: PatchSelector,
        },
        Custom(String),
    }

    impl Key {
        pub fn attach(&self, manifest: &ExternalManifest) -> SettingKey {
            match self {
                Self::Standard(id) => SettingKey::Standard(*id),
                Self::Indexed {
                    capability,
                    selector,
                } => SettingKey::Indexed {
                    capability: *capability,
                    selector: selector.clone(),
                },
                Self::Custom(id) => SettingKey::Custom(CustomSettingKey {
                    plugin_id: manifest.plugin_id.clone(),
                    id: id.clone(),
                }),
            }
        }
    }

    #[derive(Deserialize, Serialize)]
    #[serde(untagged, deny_unknown_fields)]
    pub enum BatchKey {
        Indexed {
            capability: CapabilityId,
            selector: PatchSelector,
        },
        Standard(CapabilityId),
        Custom {
            custom: String,
        },
    }

    impl BatchKey {
        pub fn matches(&self, key: &Key) -> bool {
            match (self, key) {
                (
                    Self::Indexed {
                        capability,
                        selector,
                    },
                    Key::Indexed {
                        capability: expected_cap,
                        selector: expected_sel,
                    },
                ) => capability == expected_cap && selector == expected_sel,
                (Self::Standard(id), Key::Standard(expected)) => id == expected,
                (Self::Custom { custom }, Key::Custom(expected)) => custom == expected,
                _ => false,
            }
        }
    }

    impl From<&Key> for BatchKey {
        fn from(key: &Key) -> Self {
            match key {
                Key::Indexed {
                    capability,
                    selector,
                } => Self::Indexed {
                    capability: *capability,
                    selector: selector.clone(),
                },
                Key::Standard(id) => Self::Standard(*id),
                Key::Custom(id) => Self::Custom { custom: id.clone() },
            }
        }
    }

    #[derive(PartialEq, Eq, Debug, Deserialize, Serialize)]
    #[serde(untagged)]
    pub enum WireValue {
        Standard(Setting),
        Custom(CustomValue),
    }

    impl From<SettingValue> for WireValue {
        fn from(value: SettingValue) -> Self {
            match value {
                SettingValue::Standard(value) | SettingValue::Indexed { setting: value, .. } => {
                    Self::Standard(value)
                }
                SettingValue::Custom { value, .. } => Self::Custom(value),
            }
        }
    }

    impl WireValue {
        pub fn attach(&self, key: &SettingKey) -> Result<SettingValue, CapabilityError> {
            match (self, key) {
                (Self::Standard(value), SettingKey::Standard(id)) if value.capability() == *id => {
                    Ok(SettingValue::Standard(value.clone()))
                }
                (
                    Self::Standard(value),
                    SettingKey::Indexed {
                        capability,
                        selector,
                    },
                ) if value.capability() == *capability => Ok(SettingValue::Indexed {
                    selector: selector.clone(),
                    setting: value.clone(),
                }),
                (Self::Custom(value), SettingKey::Custom(key)) => Ok(SettingValue::Custom {
                    key: key.clone(),
                    value: value.clone(),
                }),
                _ => Err(CapabilityError::InvalidResponse),
            }
        }
    }

    pub type ScopedReadback = Readback<WireValue>;
    pub type ScopedBatch = BatchReadback<BatchKey, WireValue>;

    #[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub enum Stamp {
        DirectHid(Generation),
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub enum Body<T> {
        Scoped(Scoped<T>),
    }

    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Scoped<T> {
        pub version: u8,
        pub trust: DirectTrust,
        pub keys: Vec<Key>,
        pub generation: Option<Stamp>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub usb: Option<(u16, u16)>,
        pub outcome: T,
    }

    impl<T> Body<T> {
        pub fn new(
            trust: DirectTrust,
            keys: Vec<Key>,
            outcome: T,
            generation: Option<Stamp>,
        ) -> Self {
            Self::with_usb(trust, keys, outcome, generation, None)
        }

        pub fn with_usb(
            trust: DirectTrust,
            keys: Vec<Key>,
            outcome: T,
            generation: Option<Stamp>,
            usb: Option<(u16, u16)>,
        ) -> Self {
            Self::Scoped(Scoped {
                version: VERSION,
                trust,
                keys,
                generation,
                usb,
                outcome,
            })
        }

        pub fn body(self) -> Scoped<T> {
            let Self::Scoped(body) = self;
            body
        }

        pub fn body_mut(&mut self) -> &mut Scoped<T> {
            let Self::Scoped(body) = self;
            body
        }
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub enum Command {
        Inspect,
        InspectForModel {
            epoch: DiscoveryEvidence,
            expected_targets: Vec<[u64; 8]>,
        },
        ReadAll {
            epoch: Option<DiscoveryEvidence>,
            target: Option<[u64; 8]>,
        },
        ReadBattery {
            epoch: DiscoveryEvidence,
            expected_targets: Vec<[u64; 8]>,
        },
        Snapshot {
            target: [u64; 8],
        },
        Commit {
            target: [u64; 8],
            before: WireValue,
            desired: WireValue,
            context: Option<u64>,
        },
        /// Single-transaction read -> compare -> preflight write -> readback
        /// executed inside one persistent worker request.
        CompareAndCommit {
            target: [u64; 8],
            expected: WireValue,
            desired: WireValue,
            context: Option<u64>,
        },
    }

    impl Command {
        pub fn discovery_evidence(&self) -> Option<&DiscoveryEvidence> {
            match self {
                Self::ReadAll { epoch, .. } => epoch.as_ref(),
                Self::InspectForModel { epoch, .. } | Self::ReadBattery { epoch, .. } => {
                    Some(epoch)
                }
                _ => None,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum ApplyResult {
        Applied,
        AlreadySet,
        Unconfirmed,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub enum Outcome {
        Inspection(Inspection),
        Inspected {
            inspection: Inspection,
            target: [u64; 8],
        },
        Settings(ScopedBatch),
        Battery(BatteryReadback),
        Snapshot(ScopedReadback),
        Committed(ApplyResult),
    }

    pub fn request_target(command: &Command) -> Option<[u64; 8]> {
        match command {
            Command::ReadAll { target, .. } => *target,
            Command::Snapshot { target }
            | Command::Commit { target, .. }
            | Command::CompareAndCommit { target, .. } => Some(*target),
            Command::Inspect | Command::InspectForModel { .. } | Command::ReadBattery { .. } => {
                None
            }
        }
    }

    pub fn validate_setting(
        manifest: &ExternalManifest,
        capability: CapabilityId,
        setting: &Setting,
        operation: Operation,
    ) -> Result<(), CapabilityError> {
        if setting.capability() != capability {
            return Err(CapabilityError::InvalidResponse);
        }
        let spec = manifest.descriptor(capability)?.value;
        if operation == Operation::Read {
            spec.validate_reading(&setting.to_value())
        } else {
            spec.validate(&setting.to_value())
        }
    }

    pub fn validate_typed_value(
        manifest: &ExternalManifest,
        value: &SettingValue,
        operation: Operation,
    ) -> Result<(), CapabilityError> {
        match value {
            SettingValue::Standard(value) => {
                manifest.validate_selector(
                    value.capability(),
                    None,
                    operation == Operation::Write,
                )?;
                validate_setting(manifest, value.capability(), value, operation)
            }
            SettingValue::Indexed { selector, setting } => {
                if operation == Operation::Write {
                    manifest.validate_patch(&rigpanel_plugin_api::CanonicalPatch {
                        capability: setting.capability(),
                        selector: Some(selector.clone()),
                        value: setting.to_value(),
                    })?;
                    validate_setting(manifest, setting.capability(), setting, operation)
                } else {
                    manifest.validate_selector(setting.capability(), Some(selector), false)?;
                    validate_setting(manifest, setting.capability(), setting, operation)
                }
            }
            SettingValue::Custom { key, value } => {
                let descriptor = manifest.custom_setting(key)?;
                if operation == Operation::Write && descriptor.write_grant().is_none() {
                    return Err(CapabilityError::UnsupportedOperation);
                }
                descriptor.validate_value(value)
            }
        }
    }

    pub fn validate_value(
        manifest: &ExternalManifest,
        key: &SettingKey,
        value: &WireValue,
        operation: Operation,
    ) -> Result<SettingValue, CapabilityError> {
        let value = value.attach(key)?;
        validate_typed_value(manifest, &value, operation)?;
        Ok(value)
    }

    pub fn standard_write_class(
        manifest: &ExternalManifest,
        capability: CapabilityId,
    ) -> Result<Option<GrantClass>, CapabilityError> {
        if !capability.is_device_setting()
            || manifest.required_grant(capability, Operation::Read) != Ok(GrantClass::Inspect)
        {
            return Err(CapabilityError::UnsupportedCapability);
        }
        Ok(manifest
            .required_grant(capability, Operation::Write)
            .ok()
            .filter(|class| matches!(class, GrantClass::Adjust | GrantClass::Onboard)))
    }

    pub fn direct_write_scope(
        manifest: &ExternalManifest,
        key: &SettingKey,
    ) -> Result<GrantClass, CapabilityError> {
        let class = match key {
            SettingKey::Standard(id) => {
                manifest.validate_selector(*id, None, true)?;
                standard_write_class(manifest, *id)?
            }
            SettingKey::Indexed {
                capability,
                selector,
            } => {
                manifest.validate_selector(*capability, Some(selector), true)?;
                standard_write_class(manifest, *capability)?
            }
            SettingKey::Custom(key) => manifest.custom_setting(key)?.write_grant(),
        };
        class
            .filter(|class| matches!(class, GrantClass::Adjust | GrantClass::Onboard))
            .ok_or(CapabilityError::UnsupportedOperation)
    }

    pub fn declares_canonical_battery(manifest: &ExternalManifest) -> bool {
        use rigpanel_plugin_api::{
            AtomicUnit, BATTERY_STATUS, ReadbackRule, TargetRole, ValueSpec, ValueSpecView,
        };
        let Ok(descriptor) = manifest.descriptor(CapabilityId::PowerBattery) else {
            return false;
        };
        manifest.power_source == rigpanel_plugin_api::PowerSource::Battery
            && descriptor.scope == TargetRole::PhysicalDevice
            && descriptor.atomic_unit == AtomicUnit::PhysicalDevice
            && descriptor.access == [(Operation::Read, GrantClass::Inspect)]
            && descriptor.readback == ReadbackRule::Exact
            && matches!(
                (descriptor.value, BATTERY_STATUS),
                (ValueSpecView::Record(actual), ValueSpec::Record(expected)) if actual == expected
            )
    }

    pub fn direct_read_keys(manifest: &ExternalManifest) -> Vec<Key> {
        manifest
            .capabilities
            .iter()
            .filter(|entry| {
                entry.selector.is_none() && standard_write_class(manifest, entry.id).is_ok()
            })
            .map(|entry| Key::Standard(entry.id))
            .chain(
                manifest
                    .settings
                    .iter()
                    .map(|setting| Key::Custom(setting.id.clone())),
            )
            .collect()
    }

    pub fn canonical_permissions(manifest: &ExternalManifest) -> PluginPermissions {
        let mut has_read_setting = !manifest.settings.is_empty();
        let mut adjust = manifest
            .settings
            .iter()
            .any(|s| s.write_grant() == Some(GrantClass::Adjust));
        let mut onboard = manifest
            .settings
            .iter()
            .any(|s| s.write_grant() == Some(GrantClass::Onboard));
        for descriptor in manifest.descriptors() {
            if let Ok(write) = standard_write_class(manifest, descriptor.id) {
                has_read_setting = true;
                if write == Some(GrantClass::Adjust) {
                    adjust = true;
                } else if write == Some(GrantClass::Onboard) {
                    onboard = true;
                }
            }
        }
        let background_battery = declares_canonical_battery(manifest);
        PluginPermissions {
            inspect: manifest.required_grant(CapabilityId::DeviceFirmwareVersion, Operation::Read)
                == Ok(GrantClass::Inspect),
            settings: ControlPermissions {
                read: has_read_setting || background_battery,
                adjust,
                onboard,
            },
            background_battery,
        }
    }
}

pub mod offline_wire {
    use rigpanel_plugin_api::{
        CapabilityError, CapabilityId, CustomSettingKey, PatchSelector, SettingKey, Value,
        diagnostics::Diagnostics, mock::MockExchange,
    };
    use serde::{Deserialize, Serialize};

    pub const MAX_FIXTURE_BYTES: usize = 512 * 1024;
    pub const WIRE_VERSION: u8 = 2;
    pub const HID_TRACE: u8 = 1;
    pub const CANDIDATE: u8 = 2;
    // Version, mode, format, level, options, little-endian package length.
    pub const WIRE_HEADER: usize = 5 + size_of::<u32>();

    #[derive(Debug, Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct OfflineReport {
        pub version: u8,
        pub result: OfflineResult,
        pub diagnostics: Diagnostics,
    }

    #[derive(Debug, Deserialize, Serialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub enum OfflineResult {
        Checked(OfflineCheck),
        Tested(OfflineTest),
        Failed(OfflineFailure),
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct OfflineCheck {
        pub plugin_id: String,
        pub content_sha256: String,
        pub capabilities: Vec<CapabilityId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub settings: Vec<CustomSettingKey>,
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct OfflineTest {
        pub plugin_id: String,
        pub cases: Vec<OfflineCaseResult>,
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub enum OfflineFailure {
        Package(String),
        Resource(String),
        Module(CapabilityError),
        Fixture,
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    #[serde(untagged, deny_unknown_fields)]
    pub enum OfflineCaseResult {
        Indexed {
            capability: CapabilityId,
            selector: PatchSelector,
            outcome: Result<(), OfflineCaseFailure>,
        },
        Standard {
            capability: CapabilityId,
            outcome: Result<(), OfflineCaseFailure>,
        },
        Custom {
            custom_setting: CustomSettingKey,
            outcome: Result<(), OfflineCaseFailure>,
        },
    }

    impl OfflineCaseResult {
        pub fn key(&self) -> SettingKey {
            match self {
                Self::Indexed {
                    capability,
                    selector,
                    ..
                } => SettingKey::Indexed {
                    capability: *capability,
                    selector: selector.clone(),
                },
                Self::Standard { capability, .. } => SettingKey::Standard(*capability),
                Self::Custom { custom_setting, .. } => SettingKey::Custom(custom_setting.clone()),
            }
        }

        pub fn outcome(&self) -> Result<(), OfflineCaseFailure> {
            match self {
                Self::Indexed { outcome, .. }
                | Self::Standard { outcome, .. }
                | Self::Custom { outcome, .. } => *outcome,
            }
        }
    }

    #[derive(Clone, Copy, Debug, Deserialize, Serialize)]
    pub struct OfflineCaseFailure {
        pub phase: OfflinePhase,
        pub error: CapabilityError,
    }

    #[derive(Clone, Copy, Debug, Deserialize, Serialize)]
    #[serde(rename_all = "snake_case")]
    pub enum OfflinePhase {
        Fixture,
        Module,
        Read,
        Inspect,
        Encode,
        Boundary,
        Write,
        Readback,
        Exchange,
    }

    impl OfflinePhase {
        pub fn label(self) -> &'static str {
            match self {
                Self::Fixture => "夹具",
                Self::Module => "模块",
                Self::Read => "读取",
                Self::Inspect => "固件检查",
                Self::Encode => "预编码",
                Self::Boundary => "边界校验",
                Self::Write => "写入",
                Self::Readback => "读回",
                Self::Exchange => "报文交换",
            }
        }

        pub fn failure(self, error: CapabilityError) -> OfflineCaseFailure {
            OfflineCaseFailure { phase: self, error }
        }

        pub fn tag(self) -> &'static str {
            match self {
                Self::Fixture => "fixture",
                Self::Module => "module",
                Self::Read => "read",
                Self::Inspect => "inspect",
                Self::Encode => "encode",
                Self::Boundary => "boundary",
                Self::Write => "write",
                Self::Readback => "readback",
                Self::Exchange => "exchange",
            }
        }
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Fixture<C> {
        version: u8,
        cases: Vec<C>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct LegacyCase {
        capability: CapabilityId,
        before: Value,
        write: Option<Value>,
        #[serde(default)]
        reject: Vec<Value>,
        exchanges: Vec<Exchange>,
        inspect_exchanges: Option<Vec<Exchange>>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DirectCase {
        target: FixtureTarget,
        #[serde(default)]
        selector: Option<PatchSelector>,
        before: Value,
        write: Option<Value>,
        #[serde(default)]
        reject: Vec<Value>,
        exchanges: Vec<DirectExchange>,
        inspect_exchanges: Option<Vec<DirectExchange>>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum FixtureTarget {
        Standard(CapabilityId),
        Custom(String),
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    enum Exchange {
        Query {
            request: Report,
            replies: Vec<Report>,
        },
        Send {
            request: Report,
        },
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    enum DirectExchange {
        Query {
            request: Report,
            replies: Vec<Report>,
        },
        Send {
            request: Report,
            #[serde(default)]
            after_ms: u8,
        },
        CleanInputTimeout {
            request: Report,
        },
    }

    #[derive(Deserialize)]
    #[serde(try_from = "String")]
    struct Report(Vec<u8>);

    impl TryFrom<String> for Report {
        type Error = &'static str;

        fn try_from(text: String) -> Result<Self, Self::Error> {
            let (pairs, remainder) = text.as_bytes().as_chunks::<2>();
            if !remainder.is_empty() {
                return Err("report hex must consist of byte pairs");
            }
            let digit = |b| char::from(b).to_digit(16).map(|n| n as u8);
            pairs
                .iter()
                .map(|&[high, low]| digit(high).zip(digit(low)).map(|(h, l)| (h << 4) | l))
                .collect::<Option<Vec<_>>>()
                .map(Self)
                .ok_or("invalid report hex")
        }
    }

    impl From<Exchange> for MockExchange {
        fn from(exchange: Exchange) -> Self {
            match exchange {
                Exchange::Query { request, replies } => Self::Query {
                    request: request.0,
                    replies: replies.into_iter().map(|report| report.0).collect(),
                },
                Exchange::Send { request } => Self::Send { request: request.0 },
            }
        }
    }

    impl From<DirectExchange> for MockExchange {
        fn from(exchange: DirectExchange) -> Self {
            match exchange {
                DirectExchange::Query { request, replies } => {
                    Exchange::Query { request, replies }.into()
                }
                DirectExchange::Send { request, after_ms } => Self::TimedSend {
                    request: request.0,
                    after_ms,
                },
                DirectExchange::CleanInputTimeout { request } => {
                    Self::CleanInputTimeout { request: request.0 }
                }
            }
        }
    }

    pub struct ParsedFixtureCase {
        pub key: SettingKey,
        pub before: Value,
        pub write: Option<Value>,
        pub reject: Vec<Value>,
        pub exchanges: Vec<MockExchange>,
        pub inspect_exchanges: Option<Vec<MockExchange>>,
    }

    fn mock_exchanges(exchanges: Vec<impl Into<MockExchange>>) -> Vec<MockExchange> {
        exchanges.into_iter().map(Into::into).collect()
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct FixtureParseError;

    pub fn parse_fixture(
        bytes: &[u8],
        plugin_id: &str,
    ) -> Result<(u8, Vec<ParsedFixtureCase>), FixtureParseError> {
        #[derive(Deserialize)]
        struct Version {
            version: u8,
        }
        let header = serde_json::from_slice::<Version>(bytes).map_err(|_| FixtureParseError)?;
        match header.version {
            1 => {
                let fixture = serde_json::from_slice::<Fixture<LegacyCase>>(bytes)
                    .map_err(|_| FixtureParseError)?;
                let cases = fixture.cases.into_iter().map(|case| ParsedFixtureCase {
                    key: SettingKey::Standard(case.capability),
                    before: case.before,
                    write: case.write,
                    reject: case.reject,
                    exchanges: mock_exchanges(case.exchanges),
                    inspect_exchanges: case.inspect_exchanges.map(mock_exchanges),
                });
                Ok((fixture.version, cases.collect()))
            }
            2 => {
                let fixture = serde_json::from_slice::<Fixture<DirectCase>>(bytes)
                    .map_err(|_| FixtureParseError)?;
                let cases = fixture
                    .cases
                    .into_iter()
                    .map(|case| {
                        let key = match (case.target, case.selector) {
                            (FixtureTarget::Standard(capability), selector) => {
                                SettingKey::standard_with_selector(capability, selector)
                            }
                            (FixtureTarget::Custom(id), None) => {
                                SettingKey::Custom(CustomSettingKey {
                                    plugin_id: plugin_id.into(),
                                    id,
                                })
                            }
                            (FixtureTarget::Custom(_), Some(_)) => return Err(FixtureParseError),
                        };
                        Ok(ParsedFixtureCase {
                            key,
                            before: case.before,
                            write: case.write,
                            reject: case.reject,
                            exchanges: mock_exchanges(case.exchanges),
                            inspect_exchanges: case.inspect_exchanges.map(mock_exchanges),
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((fixture.version, cases))
            }
            _ => Err(FixtureParseError),
        }
    }
}

/// Read-only grant and lock helpers shared by `rigpanel-worker` so the worker
/// never depends on `rigpanel-platform` (nor TLS / HTTP / image decoders).
pub mod grant_reader {
    use super::*;

    pub const PUBLISH_PREFIX: &str = ".rigpanel-publish-";
    const MAX_GRANT_BYTES: usize = 768;

    #[derive(Clone, Copy, Default, Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    pub struct Revision {
        pub package: u64,
        pub settings: u64,
        pub session: u64,
        #[serde(default, skip_serializing_if = "is_initial")]
        pub direct_sequence: u64,
    }

    fn is_initial(sequence: &u64) -> bool {
        *sequence == 0
    }

    impl Revision {
        fn advanced(self, package: bool, settings: bool) -> Option<Self> {
            let mut next = self;
            if package {
                next.package = next.package.checked_add(1)?;
            }
            if settings {
                next.settings = next.settings.checked_add(1)?;
            }
            next.session = next.session.checked_add(1)?;
            Some(next)
        }
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RevisionRecord {
        prior: Revision,
        publishing: Option<String>,
    }

    #[derive(Clone, Copy, Default, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ObservationGenerations {
        inspect: Option<u64>,
        read: Option<u64>,
    }

    impl ObservationGenerations {
        fn valid(self, permissions: PluginPermissions, grant: u64) -> bool {
            let valid_scope = |sequence, enabled| match sequence {
                Some(sequence) => enabled && (1..=grant).contains(&sequence),
                None => !enabled,
            };
            valid_scope(self.inspect, permissions.inspect)
                && valid_scope(self.read, permissions.settings.read)
        }
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RecordGeneration {
        package: u64,
        grant: u64,
        #[serde(default)]
        observations: Option<ObservationGenerations>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Record {
        version: u8,
        plugin_id: String,
        grant_version: u16,
        content_sha256: String,
        trust: DirectTrust,
        generation: RecordGeneration,
        permissions: PluginPermissions,
    }

    impl Record {
        fn is_current(&self, revision: Revision) -> bool {
            self.generation.package == revision.package
                && self.generation.grant > 0
                && self.generation.grant == revision.direct_sequence
        }
    }

    fn read_small_file(path: &Path, max_bytes: usize) -> Result<Option<Vec<u8>>, ()> {
        let regular = |metadata: &fs::Metadata| {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                metadata.is_file() && metadata.file_attributes() & 0x0400 == 0
            }
            #[cfg(not(windows))]
            metadata.is_file()
        };
        match fs::symlink_metadata(path) {
            Ok(metadata) if regular(&metadata) => {}
            Ok(_) => return Err(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(()),
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let file = options.open(path).map_err(|_| ())?;
        if !file.metadata().is_ok_and(|metadata| regular(&metadata)) {
            return Err(());
        }
        let mut actual = Vec::new();
        file.take(max_bytes as u64 + 1)
            .read_to_end(&mut actual)
            .map_err(|_| ())?;
        if actual.len() > max_bytes {
            return Err(());
        }
        Ok(Some(actual))
    }

    fn publish_name(name: &str) -> bool {
        name.strip_prefix(PUBLISH_PREFIX).is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct GrantReadError;

    pub fn revision(root: &Path, id: &str) -> Result<Revision, GrantReadError> {
        if !valid_plugin_id(id) {
            return Err(GrantReadError);
        }
        let path = root.join(format!("{id}.external-revision.json"));
        let Some(bytes) = read_small_file(&path, 512).map_err(|()| GrantReadError)? else {
            return Ok(Revision::default());
        };
        let record: RevisionRecord = serde_json::from_slice(&bytes).map_err(|_| GrantReadError)?;
        let Some(publishing) = record.publishing else {
            return Ok(record.prior);
        };
        if !publish_name(&publishing) {
            return Err(GrantReadError);
        }
        let plugins_dir = root.with_file_name("plugins");
        match fs::symlink_metadata(plugins_dir.join(publishing)) {
            Ok(_) => Ok(record.prior),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                record.prior.advanced(true, true).ok_or(GrantReadError)
            }
            Err(_) => Err(GrantReadError),
        }
    }

    fn valid_selection(selected: PluginPermissions, available: PluginPermissions) -> bool {
        let write = selected.settings.adjust || selected.settings.onboard;
        (!write || selected.settings.read)
            && (!selected.background_battery || selected.settings.read)
            && (!selected.settings.read || available.settings.read)
            && (!selected.settings.adjust || available.settings.adjust)
            && (!selected.settings.onboard || available.settings.onboard)
            && (!selected.inspect || available.inspect)
            && (!selected.background_battery || available.background_battery)
    }

    fn legacy_scope_unchanged(
        manifest: &ExternalManifest,
        selected: PluginPermissions,
        available: PluginPermissions,
    ) -> bool {
        let has_settings = !manifest.settings.is_empty()
            || manifest
                .descriptors()
                .any(|d| scoped_wire::standard_write_class(manifest, d.id).is_ok());
        if selected.background_battery || (selected.settings.read && !has_settings) {
            return false;
        }
        let _ = available;
        const USB: UsbId = UsbId {
            vid: 0x3302,
            pid: 0x4322,
        };
        if manifest.primary_match().usb() != USB
            || manifest.hid.interface != 0
            || manifest.hid.usage_page != 0x000c
            || manifest.hid.usage != 1
            || manifest.hid.input_bytes != 64
            || manifest.hid.output_bytes != 64
            || manifest.hid.input_report_id != 0x4b
            || manifest.hid.output_report_id != 0x4b
        {
            return true;
        }
        !selected.inspect
            && (!selected.settings.read
                || !manifest.descriptors().any(|d| {
                    matches!(
                        d.id,
                        CapabilityId::AudioDeviceVolume | CapabilityId::AudioOutputGain
                    )
                }))
    }

    fn load_record(root: &Path, id: &str, legacy: bool) -> Result<Option<Record>, ()> {
        if !valid_plugin_id(id) {
            return Err(());
        }
        let suffix = if legacy {
            ".external.direct-hid.json"
        } else {
            ".external.direct-hid.v2.json"
        };
        let path = root.join(format!("{id}{suffix}"));
        let Some(bytes) = read_small_file(&path, MAX_GRANT_BYTES)? else {
            return Ok(None);
        };
        let record: Record = serde_json::from_slice(&bytes).map_err(|_| ())?;
        let expected_version = if legacy { 1 } else { 2 };
        if record.version != expected_version
            || record.plugin_id != id
            || record.trust != DirectTrust::DirectHid
            || (legacy
                && (record.generation.observations.is_some()
                    || record.permissions.background_battery))
        {
            return Err(());
        }
        Ok(Some(record))
    }

    pub fn current_direct(
        root: &Path,
        manifest: &ExternalManifest,
        content_sha256: &str,
    ) -> Result<(Generation, PluginPermissions), CapabilityError> {
        let rev =
            revision(root, &manifest.plugin_id).map_err(|_| CapabilityError::GrantUnavailable)?;
        let unavailable = (
            Generation::unavailable(rev.package, rev.direct_sequence),
            PluginPermissions::default(),
        );
        let (record, legacy) = match load_record(root, &manifest.plugin_id, false)
            .map_err(|()| CapabilityError::GrantUnavailable)?
        {
            Some(record) => (record, false),
            None => match load_record(root, &manifest.plugin_id, true) {
                Ok(Some(record)) => (record, true),
                Ok(None) | Err(()) => return Ok(unavailable),
            },
        };
        if !record.is_current(rev)
            || record.grant_version != manifest.grant_version
            || record.content_sha256 != content_sha256
        {
            return Ok(unavailable);
        }
        let available = scoped_wire::canonical_permissions(manifest);
        if !valid_selection(record.permissions, available)
            || (legacy && !legacy_scope_unchanged(manifest, record.permissions, available))
        {
            return Ok(unavailable);
        }
        if let Some(obs) = record.generation.observations
            && !obs.valid(record.permissions, record.generation.grant)
        {
            return Err(CapabilityError::GrantUnavailable);
        }
        Ok((
            Generation::active(record.generation.package, record.generation.grant),
            record.permissions,
        ))
    }

    pub fn lock_directory(root: &Path) -> Result<PathBuf, CapabilityError> {
        Ok(root
            .parent()
            .ok_or(CapabilityError::GrantUnavailable)?
            .join("locks"))
    }

    fn lock_named(root: &Path, name: &str, from_worker: bool) -> Result<fs::File, CapabilityError> {
        let directory = lock_directory(root)?;
        fs::create_dir_all(&directory).map_err(|_| CapabilityError::GrantUnavailable)?;
        let domain = if from_worker { "worker" } else { "host" };
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(format!("{name}.{domain}.lock")))
            .map_err(|_| CapabilityError::GrantUnavailable)?;
        file.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => CapabilityError::Busy,
            fs::TryLockError::Error(_) => CapabilityError::GrantUnavailable,
        })?;
        Ok(file)
    }

    pub fn lock_worker_device(
        root: &Path,
        plugin_id: &str,
        usb: UsbId,
    ) -> Result<(fs::File, fs::File), CapabilityError> {
        if !valid_plugin_id(plugin_id) {
            return Err(CapabilityError::PermissionDenied);
        }
        let grant_lock = lock_named(root, &format!("{plugin_id}.external-grant"), true)?;
        let model_lock = if usb.vid == 0x3302 && usb.pid == 0x4322 {
            lock_named(root, "nicehck.pureaural", true)?
        } else {
            lock_named(root, &format!("usb-{:04x}-{:04x}", usb.vid, usb.pid), true)?
        };
        Ok((model_lock, grant_lock))
    }
}

pub mod macro_wire {
    use rigpanel_plugin_api::MacroProgram;
    use serde::{Deserialize, Serialize};

    pub const MAX_SOURCE_BYTES: usize = crate::MAX_REQUEST_BYTES;

    #[derive(Debug, Deserialize, Serialize)]
    #[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
    pub enum MacroCompileReply {
        Ok { program: MacroProgram },
        TimedOut,
        MemoryLimitExceeded,
        OutputTooLarge,
        Failed,
    }
}
