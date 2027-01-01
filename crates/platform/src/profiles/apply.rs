//! Non-atomic multi-device Profile application returning honest 3-state
//! diagnostics with zero speculative writes to offline, unauthorized,
//! unverified, or ambiguous devices.

use super::schema::GlobalProfile;
use crate::macros::DevicePatchExecutor;
use rigpanel_plugin_api::{LogicalDeviceId, SettingKey, SettingValue};
use serde::{Deserialize, Serialize};

/// Readiness check result for one `(LogicalDeviceId, SettingKey)` target.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetAvailability {
    Ready,
    Offline,
    Unauthorized,
    Unverified,
    Ambiguous,
    Unsupported,
}

/// Honest 3-state execution outcome for every device setting operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyState {
    Verified,
    NotExecuted,
    UnverifiedNotRestored,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplyOutcome {
    pub state: ApplyState,
    pub verified_value: Option<SettingValue>,
    pub detail: Option<String>,
}

impl ApplyOutcome {
    pub fn verified(value: SettingValue) -> Self {
        Self {
            state: ApplyState::Verified,
            verified_value: Some(value),
            detail: None,
        }
    }

    pub fn not_executed(detail: impl Into<String>) -> Self {
        Self {
            state: ApplyState::NotExecuted,
            verified_value: None,
            detail: Some(detail.into()),
        }
    }

    pub fn unverified_not_restored(detail: impl Into<String>) -> Self {
        Self {
            state: ApplyState::UnverifiedNotRestored,
            verified_value: None,
            detail: Some(detail.into()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileApplyItemReport {
    pub target: LogicalDeviceId,
    pub key: SettingKey,
    pub state: ApplyState,
    pub skip_reason: Option<TargetAvailability>,
    pub verified_value: Option<SettingValue>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileApplyReport {
    pub profile_id: String,
    /// Always `false`: cross-device profile apply is explicitly non-atomic.
    pub is_atomic_transaction: bool,
    pub items: Vec<ProfileApplyItemReport>,
}

impl ProfileApplyReport {
    pub fn verified_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.state == ApplyState::Verified)
            .count()
    }

    pub fn not_executed_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.state == ApplyState::NotExecuted)
            .count()
    }

    pub fn unverified_not_restored_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.state == ApplyState::UnverifiedNotRestored)
            .count()
    }

    pub fn all_verified(&self) -> bool {
        self.items
            .iter()
            .all(|item| item.state == ApplyState::Verified)
    }
}

/// Apply a validated global Profile across its bound targets without pretending
/// cross-device execution is atomic. Any target that is offline, unauthorized,
/// unverified, ambiguous, or unsupported is skipped before `apply_setting` is
/// ever invoked (zero speculative writes).
pub fn apply_profile(
    profile: &GlobalProfile,
    executor: &mut dyn DevicePatchExecutor,
) -> ProfileApplyReport {
    let mut items = Vec::new();
    for target in &profile.targets {
        for setting in &target.settings {
            let key = setting.key();
            let availability = executor.check_target(&target.logical_device, &key);
            if availability != TargetAvailability::Ready {
                items.push(ProfileApplyItemReport {
                    target: target.logical_device.clone(),
                    key,
                    state: ApplyState::NotExecuted,
                    skip_reason: Some(availability),
                    verified_value: None,
                    detail: Some(format!("skipped target ({availability:?})")),
                });
                continue;
            }
            let outcome = executor.apply_setting(&target.logical_device, setting);
            items.push(ProfileApplyItemReport {
                target: target.logical_device.clone(),
                key,
                state: outcome.state,
                skip_reason: None,
                verified_value: outcome.verified_value,
                detail: outcome.detail,
            });
        }
    }
    ProfileApplyReport {
        profile_id: profile.id.clone(),
        is_atomic_transaction: false,
        items,
    }
}
