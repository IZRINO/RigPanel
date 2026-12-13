//! Merges inert external packages. No adapter is opened here.
use super::*;
use rigpanel_plugin_api::{AtomicUnit, BATTERY_STATUS, ManifestView, ReadbackRule, TargetRole};
use rigpanel_plugin_luau::loader::{self, Package};

#[derive(Clone, Copy)]
pub(super) enum Entry<'a> {
    External(&'a Package),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustPath {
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
    pub(super) fn for_id(plugins: &Path, _id: &str) -> Self {
        Self::scan(plugins)
    }

    pub(super) fn scan(plugins: &Path) -> Self {
        Self::try_scan(plugins).unwrap_or_default()
    }

    pub(super) fn try_scan(plugins: &Path) -> Result<Self, loader::LoadError> {
        Self::detailed_scan(plugins).map(|scan| Self {
            packages: scan.packages,
        })
    }

    pub(super) fn detailed_scan(plugins: &Path) -> Result<loader::Scan, loader::LoadError> {
        loader::scan(plugins, &[])
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        self.packages.iter().map(Entry::External)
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
        let Self::External(p) = self;
        p.manifest().view()
    }

    pub(super) fn eq_sample_rate(self) -> Option<u32> {
        let Self::External(p) = self;
        p.manifest().eq_sample_rate_hz
    }

    pub(super) fn fingerprint(self) -> Option<&'a str> {
        let Self::External(p) = self;
        Some(p.content_sha256())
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
    fn external_packages_keep_expected_fingerprint_and_allow_formerly_bundled_ids() {
        let archive = loader::parse(
            loader::PackageFormat::SingleFile,
            include_bytes!("../../../plugins/examples/pureaural-demo.rgp.luau"),
        )
        .unwrap();
        let entry = Entry::External(&archive);
        assert_eq!(entry.fingerprint(), Some(archive.content_sha256()));
        assert!(entry.expected(Some(archive.content_sha256())).is_ok());
        assert_eq!(
            entry.expected(Some(&"0".repeat(64))).err(),
            Some(CapabilityError::PermissionDenied)
        );

        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp"),
            dir.path().join("nicehck.pureaural.rgp"),
        )
        .unwrap();
        let scan = Registry::detailed_scan(dir.path()).unwrap();
        assert!(scan.rejected.is_empty());
        assert_eq!(scan.packages.len(), 1);
        assert_eq!(scan.packages[0].manifest().plugin_id, "nicehck.pureaural");
    }
}
