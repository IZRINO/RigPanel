use super::*;
use crate::plugin_management::PluginPermissions;
use rigpanel_plugin_luau::{MockHidTransport, loader};

const PUREAURAL_ID: &str = "nicehck.pureaural";

fn candidate(root: &Path) -> Result<Package, CapabilityError> {
    let scan =
        loader::scan(&plugin_dir(root), &[]).map_err(|_| CapabilityError::PermissionDenied)?;
    scan.packages
        .into_iter()
        .find(|package| package.manifest().plugin_id == PUREAURAL_ID)
        .ok_or(CapabilityError::PermissionDenied)
}

/// Loads the imported `nicehck.pureaural` package from `LOCALAPPDATA/RigPanel/plugins`
/// and runs it against synthetic HID exchanges in the supervised RGP2 fixture.
#[doc(hidden)]
pub struct PureAuralCandidateFixture {
    root: PathBuf,
    package: Package,
}

impl PureAuralCandidateFixture {
    pub fn load() -> Result<Self, CapabilityError> {
        let root = root()?;
        let package = candidate(&root)?;
        Ok(Self { root, package })
    }

    fn recheck(&self) -> Result<(), CapabilityError> {
        let current = candidate(&self.root)?;
        if current.path() != self.package.path()
            || current.content_sha256() != self.package.content_sha256()
        {
            return Err(CapabilityError::PermissionDenied);
        }
        Ok(())
    }

    fn call(&self, body: &str) -> Result<String, CapabilityError> {
        call_worker(
            &self.root,
            Entry::External(&self.package),
            body,
            direct_host_error,
        )
    }

    pub fn grant(&self, permissions: PluginPermissions) -> Result<(), CapabilityError> {
        let _directory = lock_plugin_management(&self.root)?;
        let _id = lock_external_grants(&self.root, PUREAURAL_ID, false)?;
        self.recheck()?;
        let (generation, _) = direct_details(&self.root, &self.package)?;
        direct_grants::save(&self.root, &self.package, generation, permissions)
            .map_err(|_| CapabilityError::GrantUnavailable)
    }

    pub fn inspect(&self) -> Result<Inspection, CapabilityError> {
        inspect_direct_rechecked(
            &self.root,
            &self.package,
            || self.recheck(),
            |body| self.call(body),
        )
    }

    pub fn read(&self) -> Result<Controls, CapabilityError> {
        let _lock = lock(&self.root, Entry::External(&self.package), false)?;
        self.recheck()?;
        read_direct_with(&self.root, &self.package, None, None, |body| {
            self.call(body)
        })
    }

    pub fn apply(
        &self,
        binding: &SessionBinding,
        before: Setting,
        desired: Setting,
    ) -> Result<ApplyResult, CapabilityError> {
        if binding.plugin_id != PUREAURAL_ID
            || binding.content_sha256.as_deref() != Some(self.package.content_sha256())
        {
            return Err(CapabilityError::PermissionDenied);
        }
        apply_direct_rechecked(
            &self.root,
            &self.package,
            binding,
            SettingValue::Standard(before),
            SettingValue::Standard(desired),
            || self.recheck(),
            |body| self.call(body),
        )
    }
}

pub(crate) fn worker_direct_fixture(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
    open: impl FnOnce(Option<[u64; 8]>) -> Result<MockHidTransport, CapabilityError>,
) -> Result<String, CapabilityError> {
    let open = |package: &Package, target: DirectHidTarget<'_>, deadline| {
        let binding = match target {
            DirectHidTarget::Bound(binding) => Some(binding),
            DirectHidTarget::Topology([binding]) => Some(*binding),
            DirectHidTarget::Discover | DirectHidTarget::Topology(_) => None,
        };
        LuauControl::new_direct_simulated(package, open(binding)?, deadline)
    };
    worker_using(root, plugins, target, text, open)
}
