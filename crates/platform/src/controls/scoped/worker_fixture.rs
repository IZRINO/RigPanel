use super::*;
use rigpanel_plugin_luau::MockHidTransport;

pub(crate) fn worker_direct_fixture(
    root: &Path,
    plugins: &Path,
    target: host::ExternalTarget<'_>,
    text: &str,
    open: impl FnOnce(Option<[u64; 8]>) -> Result<MockHidTransport, CapabilityError>,
) -> Result<String, CapabilityError> {
    if decode::<Body<Command>>(text)?.body().trust != TrustPath::DirectHid {
        return Err(CapabilityError::UnsupportedOperation);
    }
    worker_using(root, plugins, target, text, |package, target, deadline| {
        let binding = match target {
            DirectHidTarget::Bound(binding) => Some(binding),
            DirectHidTarget::Topology([binding]) => Some(*binding),
            DirectHidTarget::Discover | DirectHidTarget::Topology(_) => None,
        };
        LuauControl::new_direct_simulated(package, open(binding)?, deadline)
    })
}
