//! The evidence that permits displaying a confirmed read after a passive scan.
use rigpanel_platform::{
    ConnectionEpoch, DirectAuthorizationEpoch, FirmwareVersion, HidTopologyEpoch, ModelRow,
    TrustPath, VerifiedAuthorizationEpoch,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Inspect(TrustPath),
    Read(TrustPath),
}

pub(super) fn can_inspect_now(row: &ModelRow) -> bool {
    if row.direct_permissions.inspect {
        ReadEvidence::capture(row, Scope::Inspect(TrustPath::DirectHid)).is_some()
    } else {
        row.connected && row.installed && row.inspect_available
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Authorization {
    Bundled,
    Verified(VerifiedAuthorizationEpoch),
    Direct(DirectAuthorizationEpoch),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ReadEvidence {
    plugin_id: String,
    content_sha256: Option<String>,
    scope: Scope,
    authorization: Authorization,
    connection: ConnectionEpoch,
    topology: Option<HidTopologyEpoch>,
    count: usize,
}

impl ReadEvidence {
    pub(super) fn capture(row: &ModelRow, scope: Scope) -> Option<Self> {
        let external = row.content_sha256.is_some();
        if !row.connected
            || row.connected_count == 0
            || ((external || matches!(scope, Scope::Read(_))) && row.connected_count != 1)
        {
            return None;
        }
        let authorization = match scope {
            Scope::Inspect(TrustPath::DirectHid)
                if external && row.direct_available.inspect && row.direct_permissions.inspect =>
            {
                Authorization::Direct(row.direct_inspect_authorization?)
            }
            Scope::Read(TrustPath::DirectHid)
                if external && row.direct_permissions.settings.read =>
            {
                Authorization::Direct(row.direct_read_authorization?)
            }
            Scope::Inspect(TrustPath::Verified) if row.installed && row.inspect_available => {
                if external {
                    Authorization::Verified(row.verified_inspect_authorization?)
                } else {
                    Authorization::Bundled
                }
            }
            Scope::Read(TrustPath::Verified) if row.control_permissions.read => {
                if external {
                    Authorization::Verified(row.verified_authorization?)
                } else {
                    Authorization::Bundled
                }
            }
            _ => return None,
        };
        Some(Self {
            plugin_id: row.plugin_id.clone(),
            content_sha256: row.content_sha256.clone(),
            scope,
            authorization,
            connection: row.connection_epoch.clone()?,
            topology: if external {
                Some(row.hid_topology.clone()?)
            } else {
                None
            },
            count: row.connected_count,
        })
    }

    pub(super) fn matches(&self, row: &ModelRow) -> bool {
        Self::capture(row, self.scope).as_ref() == Some(self)
    }

    pub(super) fn scope(&self) -> Scope {
        self.scope
    }
}

pub(super) type FirmwareReadback = (FirmwareVersion, ReadEvidence);

#[cfg(test)]
mod tests;
