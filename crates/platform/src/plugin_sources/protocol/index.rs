use super::{Artifact, IndexUrl, MAX_ENTRY_URL_BYTES, ProtocolError, is_lower_hex, strict_https};
use rigpanel_plugin_api::{DeviceCategory, ExternalMatch, valid_plugin_id};
use rigpanel_plugin_package::loader::{MAX_PACKAGE_BYTES, PackageFormat};
use ring::{digest, signature};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    marker::PhantomData,
    str::FromStr,
};

pub const MAX_INDEX_BYTES: usize = 512 * 1024;
pub const MAX_INDEX_ENTRIES: usize = 512;
const MAX_SEQUENCE: u64 = (1_u64 << 53) - 1;
const SIGNATURE_DOMAIN: &[u8] = b"RigPanel official index v1\0";
const MAX_RELEASE_KEYS: usize = 16;
const MAX_RELEASE_KEYSET_BYTES: usize = 8 * 1024;

/// Distribution versions compare numerically and never contain pre-releases.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Version([u64; 3]);

impl Version {
    pub fn parse(raw: &str) -> Result<Self, ProtocolError> {
        raw.parse()
    }
}

impl FromStr for Version {
    type Err = ProtocolError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let invalid = ProtocolError::InvalidVersion;
        let mut components = raw.split('.');
        let mut version = [0; 3];
        for component in &mut version {
            let digits = components.next().ok_or(invalid)?;
            if digits.is_empty()
                || digits.len() > 1 && digits.starts_with('0')
                || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(invalid);
            }
            *component = digits.parse().map_err(|_| invalid)?;
        }
        if components.next().is_some() {
            return Err(invalid);
        }
        Ok(Self(version))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    SourceDeclared,
    OfflineChecked,
    HardwareValidated,
}

impl fmt::Display for VerificationStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SourceDeclared => "来源声明",
            Self::OfflineChecked => "离线检查通过",
            Self::HardwareValidated => "实物已验",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Incompatibility {
    MissingManifestVersion,
    UnsupportedManifest,
    RequiresNewerHost,
}

impl fmt::Display for Incompatibility {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingManifestVersion => "旧版包清单未声明分发版本",
            Self::UnsupportedManifest => "不支持该插件包清单版本",
            Self::RequiresNewerHost => "需要较新版本的 RigPanel",
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub plugin_id: String,
    pub version: Version,
    pub device: String,
    pub short_name: String,
    pub category: DeviceCategory,
    pub device_match: ExternalMatch,
    pub extra_matches: Vec<ExternalMatch>,
    pub format: PackageFormat,
    pub artifact: Artifact,
    pub size_bytes: u32,
    pub content_sha256: String,
    pub raw_sha256: String,
    pub schema_version: u16,
    pub min_rigpanel_version: Version,
    pub verification_status: VerificationStatus,
    pub evidence_url: Option<String>,
}

impl Entry {
    pub fn all_matches(&self) -> impl Iterator<Item = ExternalMatch> + '_ {
        std::iter::once(self.device_match).chain(self.extra_matches.iter().copied())
    }

    pub fn compatibility(&self, host: Version) -> Result<(), Incompatibility> {
        match self.schema_version {
            1 => Err(Incompatibility::MissingManifestVersion),
            2..=4 if self.min_rigpanel_version > host => Err(Incompatibility::RequiresNewerHost),
            2..=4 => Ok(()),
            _ => Err(Incompatibility::UnsupportedManifest),
        }
    }

    /// Compare an entry against a Cargo/SemVer host version string, including
    /// optional pre-release or build metadata. Pre-releases of `min_rigpanel_version`
    /// remain below the final release gate.
    pub fn host_compatibility(&self, host_semver: &str) -> Result<(), Incompatibility> {
        let version = host_semver.split('+').next().unwrap_or(host_semver);
        let (core, prerelease) = version
            .split_once('-')
            .map_or((version, false), |(core, _)| (core, true));
        let Ok(host) = Version::parse(core) else {
            return Err(Incompatibility::RequiresNewerHost);
        };
        self.compatibility(host)?;
        if prerelease && host == self.min_rigpanel_version {
            return Err(Incompatibility::RequiresNewerHost);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfficialStamp {
    pub sequence: u64,
    pub message_sha256: String,
}

#[derive(Clone, Debug, Default)]
pub struct OfficialKeys(BTreeMap<String, [u8; 32]>);

impl OfficialKeys {
    /// Player builds pin release keys at build time, never from a network response
    /// or mutable local configuration. Without a project key, fail closed.
    pub fn builtin() -> Self {
        if let Some(keyset) = option_env!("RIGPANEL_OFFICIAL_INDEX_KEYS") {
            return Self::from_release_keyset(keyset).unwrap_or_default();
        }
        let configured = match (
            option_env!("RIGPANEL_OFFICIAL_INDEX_KEY_ID"),
            option_env!("RIGPANEL_OFFICIAL_INDEX_PUBLIC_KEY"),
        ) {
            (Some(id), Some(hex)) if valid_text(id) => {
                decode_key(hex).map(|key| (id.to_owned(), key))
            }
            _ => None,
        };
        Self::new(configured)
    }

    pub fn new(keys: impl IntoIterator<Item = (String, [u8; 32])>) -> Self {
        Self(keys.into_iter().collect())
    }

    /// Validate the complete build-time keyset, including overlapping keys for rotation.
    pub fn from_release_keyset(json: &str) -> Result<Self, ProtocolError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Record {
            key_id: String,
            public_key: String,
        }

        let invalid = ProtocolError::InvalidOfficialKeyset;
        if json.len() > MAX_RELEASE_KEYSET_BYTES {
            return Err(invalid);
        }
        let entries: Vec<Object<Record>> = serde_json::from_str(json).map_err(|_| invalid)?;
        if entries.len() > MAX_RELEASE_KEYS {
            return Err(invalid);
        }
        let mut keys = BTreeMap::new();
        for Object(entry) in entries {
            if !valid_text(&entry.key_id) {
                return Err(invalid);
            }
            let key = decode_key(&entry.public_key).ok_or(invalid)?;
            if keys.insert(entry.key_id, key).is_some() {
                return Err(invalid);
            }
        }
        Ok(Self(keys))
    }
}

fn decode_key(hex: &str) -> Option<[u8; 32]> {
    if !is_lower_hex(hex, 64) {
        return None;
    }
    let mut key = [0; 32];
    hex::decode_to_slice(hex, &mut key).ok()?;
    Some(key)
}

pub fn official_message(raw_payload: &[u8]) -> Vec<u8> {
    [SIGNATURE_DOMAIN, raw_payload].concat()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(digest::digest(&digest::SHA256, bytes))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Index {
    pub entries: Vec<Entry>,
    pub official: Option<OfficialStamp>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<'a> {
    #[serde(borrow)]
    payload: &'a RawValue,
    #[serde(default, deserialize_with = "present")]
    signature: Option<Object<WireSignature>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSignature {
    key_id: String,
    ed25519: String,
}

#[derive(Deserialize)]
struct SchemaVersion {
    index_schema_version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    #[serde(rename = "index_schema_version")]
    _index_schema_version: u64,
    plugins: Vec<Object<WireEntry>>,
    #[serde(default, deserialize_with = "present")]
    source_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    sequence: Option<u64>,
}

#[derive(Deserialize)]
enum WireFormat {
    #[serde(rename = ".rgp.luau")]
    SingleFile,
    #[serde(rename = ".rgp")]
    Zip,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireEntry {
    plugin_id: String,
    version: Version,
    device: String,
    short_name: String,
    category: DeviceCategory,
    #[serde(rename = "match")]
    device_match: Object<ExternalMatch>,
    #[serde(default)]
    extra_matches: Vec<Object<ExternalMatch>>,
    format: WireFormat,
    download_url: String,
    size_bytes: u32,
    content_sha256: String,
    raw_sha256: String,
    schema_version: u16,
    min_rigpanel_version: Version,
    verification_status: VerificationStatus,
    #[serde(default, deserialize_with = "present")]
    evidence_url: Option<String>,
}

/// Optional fields can be omitted but their defined wire types do not permit JSON null.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

// Serde's derived struct decoder also admits sequences of positional fields.
// The v1 wire protocol requires named object fields at every structured position.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 128 && !text.chars().any(char::is_control)
}

impl WireEntry {
    fn validate(self, index_url: &IndexUrl) -> Result<Entry, ProtocolError> {
        if !valid_plugin_id(&self.plugin_id)
            || !valid_text(&self.device)
            || !valid_text(&self.short_name)
            || self.device_match.0.validate().is_err()
            || self.size_bytes == 0
            || self.size_bytes as usize > MAX_PACKAGE_BYTES
            || self.schema_version == 0
            || !is_lower_hex(&self.content_sha256, 64)
            || !is_lower_hex(&self.raw_sha256, 64)
            || self.verification_status == VerificationStatus::HardwareValidated
                && self.evidence_url.is_none()
            || self
                .evidence_url
                .as_ref()
                .is_some_and(|url| url.len() > MAX_ENTRY_URL_BYTES || strict_https(url).is_none())
        {
            return Err(ProtocolError::InvalidIndex);
        }
        let format = match self.format {
            WireFormat::SingleFile => PackageFormat::SingleFile,
            WireFormat::Zip => PackageFormat::Zip,
        };
        if !self.extra_matches.is_empty() && self.schema_version < 4 {
            return Err(ProtocolError::InvalidIndex);
        }
        let extra_matches: Vec<ExternalMatch> = self
            .extra_matches
            .into_iter()
            .map(|Object(item)| item)
            .collect();
        if extra_matches.len() >= rigpanel_plugin_api::MAX_MATCHES_V4 {
            return Err(ProtocolError::InvalidIndex);
        }
        let mut seen = vec![self.device_match.0];
        for item in &extra_matches {
            if item.validate().is_err()
                || seen.iter().any(|prev| {
                    prev.vid == item.vid
                        && prev.pid == item.pid
                        && prev.connection == item.connection
                })
            {
                return Err(ProtocolError::InvalidIndex);
            }
            seen.push(*item);
        }
        let artifact = Artifact::parse(&self.download_url, index_url, &self.raw_sha256, format)?;
        Ok(Entry {
            plugin_id: self.plugin_id,
            version: self.version,
            device: self.device,
            short_name: self.short_name,
            category: self.category,
            device_match: self.device_match.0,
            extra_matches,
            format,
            artifact,
            size_bytes: self.size_bytes,
            content_sha256: self.content_sha256,
            raw_sha256: self.raw_sha256,
            schema_version: self.schema_version,
            min_rigpanel_version: self.min_rigpanel_version,
            verification_status: self.verification_status,
            evidence_url: self.evidence_url,
        })
    }
}

/// The presence of trusted keys, not anything advertised by the index, selects official mode.
pub fn parse_index(
    bytes: &[u8],
    index_url: &IndexUrl,
    official_keys: Option<&OfficialKeys>,
) -> Result<Index, ProtocolError> {
    if bytes.len() > MAX_INDEX_BYTES {
        return Err(ProtocolError::IndexTooLarge);
    }
    let Object(envelope): Object<Envelope<'_>> =
        serde_json::from_slice(bytes).map_err(|_| ProtocolError::InvalidIndex)?;
    let raw = envelope.payload.get();
    let Object(schema): Object<SchemaVersion> =
        serde_json::from_str(raw).map_err(|_| ProtocolError::InvalidIndex)?;
    if schema.index_schema_version != 1 {
        return Err(ProtocolError::UnsupportedIndexVersion);
    }
    let Object(payload): Object<Payload> =
        serde_json::from_str(raw).map_err(|_| ProtocolError::InvalidIndex)?;
    let sequence = match (payload.source_id.as_deref(), payload.sequence) {
        (None, None) => None,
        (Some("rigpanel"), Some(sequence @ 1..=MAX_SEQUENCE)) => Some(sequence),
        _ => return Err(ProtocolError::InvalidOfficialPayload),
    };
    if let Some(Object(signature)) = &envelope.signature
        && (!valid_text(&signature.key_id) || !is_lower_hex(&signature.ed25519, 128))
    {
        return Err(ProtocolError::InvalidSignature);
    }
    let official = match official_keys {
        Some(keys) => {
            let sequence = sequence.ok_or(ProtocolError::InvalidOfficialPayload)?;
            let Object(signature) = envelope.signature.ok_or(ProtocolError::MissingSignature)?;
            let public_key = keys
                .0
                .get(&signature.key_id)
                .ok_or(ProtocolError::UnknownSigningKey)?;
            let mut signature_bytes = [0; 64];
            hex::decode_to_slice(signature.ed25519, &mut signature_bytes)
                .map_err(|_| ProtocolError::InvalidSignature)?;
            let message = official_message(raw.as_bytes());
            signature::UnparsedPublicKey::new(&signature::ED25519, public_key)
                .verify(&message, &signature_bytes)
                .map_err(|_| ProtocolError::InvalidSignature)?;
            Some(OfficialStamp {
                sequence,
                message_sha256: sha256_hex(&message),
            })
        }
        None => None,
    };

    if payload.plugins.len() > MAX_INDEX_ENTRIES {
        return Err(ProtocolError::TooManyEntries);
    }
    let mut ids = BTreeSet::new();
    let entries = payload
        .plugins
        .into_iter()
        .map(|Object(wire)| {
            if !ids.insert((wire.plugin_id.clone(), wire.version)) {
                return Err(ProtocolError::InvalidIndex);
            }
            wire.validate(index_url)
        })
        .collect::<Result<_, _>>()?;
    Ok(Index { entries, official })
}
