//! Merges the static catalog and inert packages. No adapter is opened here.
use super::*;
use rigpanel_devices::HidCollection;
use rigpanel_plugin_api::{
    AtomicUnit, BATTERY_STATUS, DeviceControl, ExternalHidPolicy, ManifestView, ReadbackRule,
    TargetRole,
};
use rigpanel_plugin_luau::loader::{self, Package};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum Entry<'a> {
    Bundled(&'a CatalogEntry),
    External(&'a Package),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustPath {
    Verified,
    DirectHid,
}

#[derive(Clone, Copy)]
enum PolicyMatch {
    None,
    Unique(ExternalHidPolicy),
    Ambiguous,
}

impl PolicyMatch {
    fn route(self, id: CapabilityId) -> Result<(TrustPath, bool), CapabilityError> {
        match self {
            Self::None => Ok((TrustPath::DirectHid, true)),
            Self::Ambiguous => Err(CapabilityError::TargetAmbiguous),
            Self::Unique(policy) => {
                let reads = (policy.read_request)(id).is_some();
                let writes = (policy.supports_write)(id);
                match (reads, writes) {
                    (true, _) => Ok((TrustPath::Verified, writes)),
                    (false, true) => Err(CapabilityError::UnsupportedOperation),
                    (false, false) => Ok((TrustPath::DirectHid, true)),
                }
            }
        }
    }
}

fn policy_match(package: &Package) -> PolicyMatch {
    let m = package.manifest();
    let collection = HidCollection::from(m.hid);
    let mut policies = CATALOG.iter().filter_map(|(_, plugin)| {
        plugin
            .controls?
            .external_hid
            .filter(|policy| (policy.matches_collection)(m.matches.usb(), collection))
    });
    match (policies.next(), policies.next()) {
        (None, _) => PolicyMatch::None,
        (Some(policy), None) => PolicyMatch::Unique(policy),
        (Some(_), Some(_)) => PolicyMatch::Ambiguous,
    }
}

pub(super) fn external_hid_policy(package: &Package) -> Option<ExternalHidPolicy> {
    match policy_match(package) {
        PolicyMatch::Unique(policy) => Some(policy),
        PolicyMatch::None | PolicyMatch::Ambiguous => None,
    }
}

pub(super) fn external_route(
    package: &Package,
    id: CapabilityId,
) -> Result<(TrustPath, bool), CapabilityError> {
    policy_match(package).route(id)
}

/// Keep the transition's static policy ambiguity guard. A unique Verified
/// policy does not determine the operations a user may explicitly grant to DirectHid.
pub(super) fn direct_route_available(package: &Package) -> bool {
    !matches!(policy_match(package), PolicyMatch::Ambiguous)
}

#[derive(Default)]
pub(super) struct Registry {
    packages: Vec<Package>,
}

impl Registry {
    pub(super) fn for_id(plugins: &Path, id: &str) -> Self {
        if is_bundled_plugin(id) {
            Self::default()
        } else {
            Self::scan(plugins)
        }
    }

    pub(super) fn scan(plugins: &Path) -> Self {
        // An unreadable external directory must not disable operations on a
        // bundled device. The dashboard separately reports an unknown count.
        Self::try_scan(plugins).unwrap_or_default()
    }

    pub(super) fn try_scan(plugins: &Path) -> Result<Self, loader::LoadError> {
        Self::detailed_scan(plugins).map(|scan| Self {
            packages: scan.packages,
        })
    }

    pub(super) fn detailed_scan(plugins: &Path) -> Result<loader::Scan, loader::LoadError> {
        let reserved: Vec<_> = CATALOG
            .iter()
            .map(|(_, plugin)| plugin.manifest.plugin_id)
            .collect();
        loader::scan(plugins, &reserved)
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        CATALOG
            .iter()
            .map(Entry::Bundled)
            .chain(self.packages.iter().map(Entry::External))
    }

    pub(super) fn external_models(&self) -> Vec<rigpanel_devices::UsbId> {
        let mut models: Vec<_> = self
            .packages
            .iter()
            .map(|p| p.manifest().matches.usb())
            .collect();
        models.sort_unstable_by_key(|id| (id.vid, id.pid));
        models.dedup();
        models
    }

    pub(super) fn find(&self, id: &str) -> Option<Entry<'_>> {
        self.entries()
            .find(|entry| entry.manifest().plugin_id() == id)
    }

    pub(super) fn verify(
        &self,
        target: host::ExternalTarget<'_>,
    ) -> Result<&Package, CapabilityError> {
        match self.find(target.plugin_id()) {
            Some(Entry::External(package))
                if package.content_sha256() == target.expected_sha256() =>
            {
                Ok(package)
            }
            _ => Err(CapabilityError::PermissionDenied),
        }
    }
}

pub(super) fn declares_canonical_battery(manifest: ManifestView<'_>) -> bool {
    let Ok(descriptor) = manifest.descriptor(CapabilityId::PowerBattery) else {
        return false;
    };
    manifest.power_source() == PowerSource::Battery
        && descriptor.scope == TargetRole::PhysicalDevice
        && descriptor.atomic_unit == AtomicUnit::PhysicalDevice
        && descriptor.access == [(Operation::Read, GrantClass::Inspect)]
        && descriptor.readback == ReadbackRule::Exact
        && matches!(
            (descriptor.value, BATTERY_STATUS),
            (ValueSpecView::Record(actual), ValueSpec::Record(expected)) if actual == expected
        )
}

impl<'a> Entry<'a> {
    pub(super) fn manifest(self) -> ManifestView<'a> {
        match self {
            Self::Bundled((_, plugin)) => plugin.manifest.view(),
            Self::External(p) => p.manifest().view(),
        }
    }

    pub(super) fn controls_available(self) -> bool {
        match self {
            Self::Bundled((_, plugin)) => plugin.controls.is_some(),
            Self::External(_) => self.battery_available() || self.setting_ids().next().is_some(),
        }
    }

    pub(super) fn battery_available(self) -> bool {
        declares_canonical_battery(self.manifest())
            && match self {
                Self::Bundled((_, plugin)) => plugin.controls.is_some(),
                Self::External(package) => external_hid_policy(package).is_some_and(|policy| {
                    (policy.read_request)(CapabilityId::PowerBattery).is_some()
                }),
            }
    }

    pub(super) fn setting_ids(self) -> impl Iterator<Item = CapabilityId> + 'a {
        let (scopes, external) = match self {
            Self::Bundled((_, p)) => (p.controls.map_or(&[][..], |c| c.scopes), false),
            Self::External(_) => (&[][..], true),
        };
        scopes
            .iter()
            .map(|&(id, _)| id)
            .chain(
                self.manifest()
                    .descriptors()
                    .map(|d| d.id)
                    .filter(move |&id| {
                        external
                            && id.is_device_setting()
                            && matches!(self, Self::External(p)
                                if matches!(external_route(p, id), Ok((TrustPath::Verified, _))))
                    }),
            )
    }

    pub(super) fn eq_sample_rate(self) -> Option<u32> {
        match self {
            Self::Bundled((_, plugin)) => plugin.controls?.eq_sample_rate_hz,
            Self::External(p) => p.manifest().eq_sample_rate_hz,
        }
    }

    pub(super) fn open(
        self,
        target: Option<[u64; 8]>,
        deadline: Instant,
    ) -> Result<Box<dyn DeviceControl>, CapabilityError> {
        match self {
            Self::Bundled((_, plugin)) => {
                let control = plugin
                    .controls
                    .ok_or(CapabilityError::UnsupportedCapability)?;
                (control.open)(target, deadline.saturating_duration_since(Instant::now()))
            }
            Self::External(p) => Ok(Box::new(super::external::open(p, target, deadline)?)),
        }
    }

    pub(super) fn fingerprint(self) -> Option<&'a str> {
        match self {
            Self::External(p) => Some(p.content_sha256()),
            Self::Bundled(_) => None,
        }
    }

    pub(super) fn expected(self, expected: Option<&str>) -> Result<Self, CapabilityError> {
        if expected.is_some() && self.fingerprint() != expected {
            return Err(CapabilityError::PermissionDenied);
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_path_is_decided_per_setting_without_fallback() {
        let known = CapabilityId::AudioDeviceVolume;
        let uncovered = CapabilityId::AudioPeq;
        let archive = loader::parse(
            loader::PackageFormat::SingleFile,
            include_bytes!("../../../plugins/examples/pureaural-demo.rgp.luau"),
        )
        .unwrap();
        let policy = external_hid_policy(&archive).unwrap();
        assert_eq!(
            PolicyMatch::Unique(policy).route(known).unwrap(),
            (TrustPath::Verified, true)
        );
        assert_eq!(
            PolicyMatch::Unique(policy).route(uncovered).unwrap(),
            (TrustPath::DirectHid, true)
        );
        for (reads, writes, expected) in [
            (true, false, Ok((TrustPath::Verified, false))),
            (false, true, Err(CapabilityError::UnsupportedOperation)),
        ] {
            let half = ExternalHidPolicy {
                read_request: if reads { |_| Some(vec![1]) } else { |_| None },
                supports_write: if writes { |_| true } else { |_| false },
                ..policy
            };
            assert_eq!(PolicyMatch::Unique(half).route(known), expected);
        }
        assert_eq!(
            PolicyMatch::None.route(known).unwrap(),
            (TrustPath::DirectHid, true)
        );
        assert_eq!(
            PolicyMatch::Ambiguous.route(known),
            Err(CapabilityError::TargetAmbiguous)
        );
    }
}
