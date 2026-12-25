//! Merges inert external packages. No adapter is opened here.
use super::*;
use rigpanel_plugin_api::{AtomicUnit, BATTERY_STATUS, ExternalManifest, ReadbackRule, TargetRole};
use rigpanel_plugin_package::loader::{self, Package};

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
        loader::scan(plugins)
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = &Package> {
        self.packages.iter()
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

    pub(super) fn find(&self, id: &str) -> Option<&Package> {
        self.packages
            .iter()
            .find(|package| package.manifest().plugin_id == id)
    }

    pub(super) fn verify(
        &self,
        target: host::ExternalTarget<'_>,
    ) -> Result<&Package, CapabilityError> {
        match self.find(target.plugin_id()) {
            Some(package) if package.content_sha256() == target.expected_sha256() => Ok(package),
            _ => Err(CapabilityError::PermissionDenied),
        }
    }
}

pub(super) fn declares_canonical_battery(manifest: &ExternalManifest) -> bool {
    let Ok(descriptor) = manifest.descriptor(CapabilityId::PowerBattery) else {
        return false;
    };
    manifest.power_source == PowerSource::Battery
        && descriptor.scope == TargetRole::PhysicalDevice
        && descriptor.atomic_unit == AtomicUnit::PhysicalDevice
        && descriptor.access == [(Operation::Read, GrantClass::Inspect)]
        && descriptor.readback == ReadbackRule::Exact
        && matches!(
            (descriptor.value, BATTERY_STATUS),
            (ValueSpecView::Record(actual), ValueSpec::Record(expected)) if actual == expected
        )
}

pub(super) fn expect_fingerprint<'a>(
    package: &'a Package,
    expected: Option<&str>,
) -> Result<&'a Package, CapabilityError> {
    if expected.is_some() && Some(package.content_sha256()) != expected {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(package)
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
        assert!(expect_fingerprint(&archive, Some(archive.content_sha256())).is_ok());
        assert_eq!(
            expect_fingerprint(&archive, Some(&"0".repeat(64))).err(),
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
