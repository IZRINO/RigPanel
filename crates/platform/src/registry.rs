//! Merges the static catalog and inert packages. No adapter is opened here.
use super::*;
use rigpanel_plugin_api::{
    AtomicUnit, BATTERY_STATUS, DeviceControl, ManifestView, ReadbackRule, TargetRole,
};
use rigpanel_plugin_luau::loader::{self, Package};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum Entry<'a> {
    Bundled(&'a CatalogEntry),
    External(&'a Package),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustPath {
    Bundled,
    DirectHid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DirectTrust {
    DirectHid,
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
            Self::External(_) => false,
        }
    }

    pub(super) fn battery_available(self) -> bool {
        match self {
            Self::Bundled((_, plugin)) => {
                declares_canonical_battery(self.manifest()) && plugin.controls.is_some()
            }
            Self::External(_) => false,
        }
    }

    pub(super) fn setting_ids(self) -> impl Iterator<Item = CapabilityId> + 'a {
        match self {
            Self::Bundled((_, p)) => p.controls.map_or(&[][..], |c| c.scopes),
            Self::External(_) => &[][..],
        }
        .iter()
        .map(|&(id, _)| id)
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
            Self::External(_) => Err(CapabilityError::UnsupportedCapability),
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
    fn external_packages_never_expose_verified_controls_battery_or_open() {
        let archive = loader::parse(
            loader::PackageFormat::SingleFile,
            include_bytes!("../../../plugins/examples/pureaural-demo.rgp.luau"),
        )
        .unwrap();
        let entry = Entry::External(&archive);
        assert!(!entry.controls_available());
        assert!(!entry.battery_available());
        assert!(entry.setting_ids().next().is_none());
        assert!(matches!(
            entry.open(None, Instant::now() + controls::DEVICE_BUDGET),
            Err(CapabilityError::UnsupportedCapability)
        ));

        let bundled = Entry::Bundled(&CATALOG[1]);
        assert!(bundled.controls_available());
        assert!(bundled.setting_ids().next().is_some());
    }
}
