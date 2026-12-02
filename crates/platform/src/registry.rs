//! Merges the static catalog and inert packages. No adapter is opened here.
use super::*;
use rigpanel_devices::HidCollection;
use rigpanel_plugin_api::{
    AtomicUnit, DeviceControl, ExternalHidPolicy, ManifestView, ReadbackRule, TargetRole, Unit,
};
use rigpanel_plugin_luau::loader::{self, Package};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum Entry<'a> {
    Bundled(&'a CatalogEntry),
    External(&'a Package),
}

pub(super) fn external_hid_policy(package: &Package) -> Option<ExternalHidPolicy> {
    let m = package.manifest();
    let collection = HidCollection::from(m.hid);
    let mut policies = CATALOG.iter().filter_map(|(_, plugin)| {
        plugin
            .controls?
            .external_hid
            .filter(|policy| (policy.matches_collection)(m.matches.usb(), collection))
    });
    let policy = policies.next()?;
    policies.next().is_none().then_some(policy)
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
        let reserved: Vec<_> = CATALOG
            .iter()
            .map(|(_, plugin)| plugin.manifest.plugin_id)
            .collect();
        Self {
            // An unreadable external directory must not disable bundled devices.
            packages: loader::scan(plugins, &reserved)
                .map(|scan| scan.packages)
                .unwrap_or_default(),
        }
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
        let manifest = self.manifest();
        let Ok(descriptor) = manifest.descriptor(CapabilityId::PowerBattery) else {
            return false;
        };
        manifest.power_source() == PowerSource::Battery
            && descriptor.scope == TargetRole::PhysicalDevice
            && descriptor.atomic_unit == AtomicUnit::PhysicalDevice
            && descriptor.access == [(Operation::Read, GrantClass::Inspect)]
            && descriptor.readback == ReadbackRule::Exact
            && matches!(
                descriptor.value,
                ValueSpecView::Record([
                    (
                        "percent",
                        ValueSpec::Integer {
                            unit: Unit::Percent,
                            min: 0,
                            max: 100,
                            step: 1
                        }
                    ),
                    ("charging", ValueSpec::Bool),
                ])
            )
            && match self {
                Self::Bundled((_, plugin)) => plugin.controls.is_some(),
                Self::External(package) => external_hid_policy(package).is_some_and(|policy| {
                    (policy.read_request)(CapabilityId::PowerBattery).is_some()
                }),
            }
    }

    pub(super) fn setting_ids(self) -> impl Iterator<Item = CapabilityId> + 'a {
        let (scopes, policy) = match self {
            Self::Bundled((_, p)) => (p.controls.map_or(&[][..], |c| c.scopes), None),
            Self::External(p) => (&[][..], external_hid_policy(p)),
        };
        scopes
            .iter()
            .map(|&(id, _)| id)
            .chain(
                self.manifest()
                    .descriptors()
                    .map(|d| d.id)
                    .filter(move |&id| {
                        id.is_device_setting()
                            && policy.is_some_and(|p| (p.read_request)(id).is_some())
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
