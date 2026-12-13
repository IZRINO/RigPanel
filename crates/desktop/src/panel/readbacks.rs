//! The evidence that permits displaying a confirmed read after a passive scan.
use rigpanel_platform::{
    ConnectionEpoch, DirectAuthorizationEpoch, FirmwareVersion, HidTopologyEpoch, ModelRow,
    TrustPath,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Inspect(TrustPath),
    Read(TrustPath),
}

pub(super) fn can_inspect_now(row: &ModelRow) -> bool {
    ReadEvidence::capture(row, Scope::Inspect(TrustPath::DirectHid)).is_some()
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ReadEvidence {
    plugin_id: String,
    content_sha256: String,
    scope: Scope,
    authorization: DirectAuthorizationEpoch,
    connection: ConnectionEpoch,
    topology: HidTopologyEpoch,
    count: usize,
}

impl ReadEvidence {
    pub(super) fn capture(row: &ModelRow, scope: Scope) -> Option<Self> {
        let content_sha256 = row.content_sha256.as_ref()?;
        if !row.connected || row.connected_count != 1 {
            return None;
        }
        let authorization = match scope {
            Scope::Inspect(TrustPath::DirectHid)
                if row.direct_available.inspect && row.direct_permissions.inspect =>
            {
                row.direct_inspect_authorization?
            }
            Scope::Read(TrustPath::DirectHid) if row.direct_permissions.settings.read => {
                row.direct_read_authorization?
            }
            _ => return None,
        };
        Some(Self {
            plugin_id: row.plugin_id.clone(),
            content_sha256: content_sha256.clone(),
            scope,
            authorization,
            connection: row.connection_epoch.clone()?,
            topology: row.hid_topology.clone()?,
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
