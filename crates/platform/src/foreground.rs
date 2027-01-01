//! Zero-polling event-driven Foreground Linkage Engine implementing every
//! rule in `docs/architecture-v2-blueprint.md#联动优先级与退出恢复规划规则`.

use crate::macros::{DevicePatchExecutor, ForegroundEvent, ForegroundSource};
use crate::profiles::{ApplyOutcome, ApplyState, GlobalProfile, TargetAvailability};
use rigpanel_devices::{ForegroundNotification, ForegroundObserver, process_image_name};
use rigpanel_plugin_api::{LogicalDeviceId, SettingKey, SettingValue};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Alt-Tab debounce window preventing rapid focus flicker from triggering
/// unnecessary profile writes or macro-set switches.
pub const FOREGROUND_DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkageRule {
    pub id: String,
    pub name: String,
    /// Normalized executable basenames matched case-insensitively (e.g. `"game.exe"`).
    pub process_names: Vec<String>,
    /// Explicit priority descending (higher value wins). Ties break by saved
    /// order in the rules slice — never by enumeration order or last-started.
    pub priority: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macro_set_id: Option<String>,
    #[serde(default)]
    pub pause_host_macros: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

impl LinkageRule {
    fn matches_exe(&self, exe: &str) -> bool {
        self.enabled
            && self
                .process_names
                .iter()
                .any(|candidate| normalize_exe_name(candidate) == exe)
    }
}

/// Normalize a full executable path or bare filename into lowercase basename.
pub fn normalize_exe_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let basename = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    basename.to_ascii_lowercase()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TakeoverEntry {
    pub original_value: SettingValue,
    pub last_verified_value: SettingValue,
    pub active_profile_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RestoreStatus {
    Restored,
    SkippedUnavailable(TargetAvailability),
    SkippedExternalChange,
    SkippedUncertain,
    FailedUnverified,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkageItemDiagnostic {
    pub target: LogicalDeviceId,
    pub key: SettingKey,
    pub state: ApplyState,
    pub restore_status: Option<RestoreStatus>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LinkageUpdate {
    pub winning_profiles: BTreeMap<LogicalDeviceId, String>,
    pub active_macro_set: Option<String>,
    pub host_macros_paused: bool,
    pub diagnostics: Vec<LinkageItemDiagnostic>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingFocus {
    pid: u32,
    executable: String,
    deadline: Instant,
}

/// Convert a `rigpanel_devices::ForegroundEvent` into a normalized
/// [`ForegroundEvent::FocusChanged`] edge for [`ForegroundLinkageEngine`].
pub fn convert_device_foreground_event(
    event: rigpanel_devices::ForegroundEvent,
) -> ForegroundEvent {
    let raw_name = event
        .image_name
        .or_else(|| event.image_path.as_deref().and_then(process_image_name))
        .unwrap_or_default();
    ForegroundEvent::FocusChanged {
        pid: event.process_id,
        executable: normalize_exe_name(&raw_name),
    }
}

/// Convert a `rigpanel_devices::ForegroundNotification` into a normalized
/// [`ForegroundEvent`] edge for [`ForegroundLinkageEngine`].
pub fn convert_device_foreground_notification(
    notification: ForegroundNotification,
) -> ForegroundEvent {
    match notification {
        ForegroundNotification::FocusChanged(event) => convert_device_foreground_event(event),
        ForegroundNotification::ProcessExited { process_id } => {
            ForegroundEvent::ProcessExited { pid: process_id }
        }
    }
}

/// Zero-polling foreground observer adapter backed by
/// `rigpanel_devices::ForegroundObserver` (`SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`
/// and `RegisterWaitForSingleObject` process-exit waits).
pub struct WindowsForegroundSource {
    observer: Option<ForegroundObserver>,
}

impl Default for WindowsForegroundSource {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsForegroundSource {
    pub fn new() -> Self {
        Self { observer: None }
    }

    pub fn is_running(&self) -> bool {
        self.observer.is_some()
    }
}

impl ForegroundSource for WindowsForegroundSource {
    fn start(&mut self, sink: Box<dyn FnMut(ForegroundEvent) + Send>) -> Result<(), String> {
        self.stop();
        let sink = Arc::new(Mutex::new(sink));
        let observer = ForegroundObserver::start_notifications(move |notification| {
            let converted = convert_device_foreground_notification(notification);
            if let Ok(mut guard) = sink.lock() {
                guard(converted);
            }
        })
        .map_err(|err| err.to_string())?;
        self.observer = Some(observer);
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(mut observer) = self.observer.take() {
            observer.stop();
        }
    }
}

impl Drop for WindowsForegroundSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Pure-Rust, zero-polling, session-scoped foreground linkage state machine.
///
/// Takeover records live exclusively in memory for the current session so a
/// crash, disconnect, or sleep event never triggers backfill writes on replug,
/// wake, or next launch.
pub struct ForegroundLinkageEngine {
    enabled: bool,
    rules: Vec<LinkageRule>,
    profiles: BTreeMap<String, GlobalProfile>,
    pinned_profile_id: Option<String>,
    instances: BTreeMap<String, BTreeSet<u32>>,
    focused: Option<(u32, String)>,
    pending_focus: Option<PendingFocus>,
    takeovers: BTreeMap<(LogicalDeviceId, SettingKey), TakeoverEntry>,
    winning_profiles: BTreeMap<LogicalDeviceId, String>,
    active_macro_set: Option<String>,
    host_macros_paused: bool,
}

impl Default for ForegroundLinkageEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ForegroundLinkageEngine {
    pub fn new() -> Self {
        Self {
            enabled: true,
            rules: Vec::new(),
            profiles: BTreeMap::new(),
            pinned_profile_id: None,
            instances: BTreeMap::new(),
            focused: None,
            pending_focus: None,
            takeovers: BTreeMap::new(),
            winning_profiles: BTreeMap::new(),
            active_macro_set: None,
            host_macros_paused: false,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn pinned_profile_id(&self) -> Option<&str> {
        self.pinned_profile_id.as_deref()
    }

    pub fn winning_profiles(&self) -> &BTreeMap<LogicalDeviceId, String> {
        &self.winning_profiles
    }

    pub fn active_macro_set(&self) -> Option<&str> {
        self.active_macro_set.as_deref()
    }

    pub fn host_macros_paused(&self) -> bool {
        self.host_macros_paused
    }

    pub fn takeovers(&self) -> &BTreeMap<(LogicalDeviceId, SettingKey), TakeoverEntry> {
        &self.takeovers
    }

    pub fn is_process_running(&self, executable: &str) -> bool {
        let exe = normalize_exe_name(executable);
        self.instances
            .get(&exe)
            .is_some_and(|pids| !pids.is_empty())
    }

    /// Exact next debounce deadline (`None` when settled / idle — zero polling).
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending_focus.as_ref().map(|pending| pending.deadline)
    }

    pub fn register_profile(&mut self, profile: GlobalProfile) {
        self.profiles.insert(profile.id.clone(), profile);
    }

    pub fn remove_profile(
        &mut self,
        profile_id: &str,
        executor: &mut dyn DevicePatchExecutor,
    ) -> LinkageUpdate {
        self.profiles.remove(profile_id);
        if self.pinned_profile_id.as_deref() == Some(profile_id) {
            self.pinned_profile_id = None;
        }
        self.reconcile(executor)
    }

    pub fn set_rules(
        &mut self,
        rules: Vec<LinkageRule>,
        executor: &mut dyn DevicePatchExecutor,
    ) -> LinkageUpdate {
        self.rules = rules;
        self.reconcile(executor)
    }

    /// Enable or disable linkage. Disabling conditionally restores all
    /// session-owned takeovers and clears active macro policy.
    pub fn set_enabled(
        &mut self,
        enabled: bool,
        executor: &mut dyn DevicePatchExecutor,
    ) -> LinkageUpdate {
        self.enabled = enabled;
        if !enabled {
            self.pending_focus = None;
            return self.restore_all_and_clear(executor);
        }
        self.reconcile(executor)
    }

    /// Manually pin a global Profile. Pinned Profiles always take precedence
    /// over automatic foreground rules until [`Self::unpin_profile`] is called.
    pub fn pin_profile(
        &mut self,
        profile_id: impl Into<String>,
        executor: &mut dyn DevicePatchExecutor,
    ) -> LinkageUpdate {
        self.pinned_profile_id = Some(profile_id.into());
        self.pending_focus = None;
        self.reconcile(executor)
    }

    /// Remove the manual pin and immediately re-evaluate active auto rules.
    pub fn unpin_profile(&mut self, executor: &mut dyn DevicePatchExecutor) -> LinkageUpdate {
        self.pinned_profile_id = None;
        self.reconcile(executor)
    }

    /// Feed a zero-polling OS foreground or process lifecycle event.
    /// Returns `Some(LinkageUpdate)` if state changed immediately (process
    /// start/exit), or `None` if a `FocusChanged` event is waiting on its
    /// 300 ms Alt-Tab debounce deadline.
    pub fn on_event(
        &mut self,
        event: ForegroundEvent,
        now: Instant,
        executor: &mut dyn DevicePatchExecutor,
    ) -> Option<LinkageUpdate> {
        match event {
            ForegroundEvent::FocusChanged { pid, executable } => {
                let exe = normalize_exe_name(&executable);
                if self
                    .focused
                    .as_ref()
                    .is_some_and(|(cur_pid, cur_exe)| *cur_pid == pid && cur_exe == &exe)
                {
                    self.pending_focus = None;
                    return None;
                }
                self.pending_focus = Some(PendingFocus {
                    pid,
                    executable: exe,
                    deadline: now + FOREGROUND_DEBOUNCE,
                });
                None
            }
            ForegroundEvent::ProcessStarted { pid, executable } => {
                let exe = normalize_exe_name(&executable);
                if pid != 0 && !exe.is_empty() {
                    self.instances.entry(exe).or_default().insert(pid);
                }
                if self.enabled {
                    Some(self.reconcile(executor))
                } else {
                    None
                }
            }
            ForegroundEvent::ProcessExited { pid } => {
                self.remove_pid(pid);
                if self
                    .pending_focus
                    .as_ref()
                    .is_some_and(|pending| pending.pid == pid)
                {
                    self.pending_focus = None;
                }
                if self
                    .focused
                    .as_ref()
                    .is_some_and(|(cur_pid, _)| *cur_pid == pid)
                {
                    self.focused = None;
                }
                if self.enabled {
                    Some(self.reconcile(executor))
                } else {
                    None
                }
            }
        }
    }

    /// Commit any pending debounced focus transition whose deadline `<= now`.
    pub fn advance_to(
        &mut self,
        now: Instant,
        executor: &mut dyn DevicePatchExecutor,
    ) -> Option<LinkageUpdate> {
        let pending = self.pending_focus.as_ref()?;
        if pending.deadline > now {
            return None;
        }
        let pending = self.pending_focus.take()?;
        if pending.executable.is_empty() {
            self.focused = None;
        } else {
            if pending.pid != 0 {
                self.instances
                    .entry(pending.executable.clone())
                    .or_default()
                    .insert(pending.pid);
            }
            self.focused = Some((pending.pid, pending.executable));
        }
        if self.enabled {
            Some(self.reconcile(executor))
        } else {
            None
        }
    }

    /// Drop takeover tracking for a disconnected device with zero writes and
    /// zero queued backfill on future replug.
    pub fn on_device_disconnected(&mut self, target: &LogicalDeviceId) {
        self.takeovers.retain(|(dev, _), _| dev != target);
        self.winning_profiles.remove(target);
    }

    /// Drop all session takeover tracking across system sleep/suspend with
    /// zero writes and zero queued backfill on wake.
    pub fn on_system_suspend(&mut self) {
        self.takeovers.clear();
        self.winning_profiles.clear();
        self.pending_focus = None;
    }

    /// Conditionally restore session-owned settings for one unbound target and
    /// drop its tracking regardless of outcome.
    pub fn on_target_unbound(
        &mut self,
        target: &LogicalDeviceId,
        executor: &mut dyn DevicePatchExecutor,
    ) -> LinkageUpdate {
        let keys: Vec<(LogicalDeviceId, SettingKey)> = self
            .takeovers
            .keys()
            .filter(|(dev, _)| dev == target)
            .cloned()
            .collect();
        let mut diagnostics = Vec::new();
        for map_key in keys {
            if let Some(entry) = self.takeovers.remove(&map_key) {
                diagnostics.push(restore_one(&map_key.0, &map_key.1, &entry, executor));
            }
        }
        self.winning_profiles.remove(target);
        LinkageUpdate {
            winning_profiles: self.winning_profiles.clone(),
            active_macro_set: self.active_macro_set.clone(),
            host_macros_paused: self.host_macros_paused,
            diagnostics,
        }
    }

    /// Graceful panel shutdown: conditionally restore still-authorized,
    /// externally unmodified session takeovers and clear in-memory state.
    pub fn shutdown(&mut self, executor: &mut dyn DevicePatchExecutor) -> LinkageUpdate {
        self.pending_focus = None;
        self.restore_all_and_clear(executor)
    }

    fn restore_all_and_clear(&mut self, executor: &mut dyn DevicePatchExecutor) -> LinkageUpdate {
        let existing = std::mem::take(&mut self.takeovers);
        let mut diagnostics = Vec::with_capacity(existing.len());
        for ((target, key), entry) in existing {
            diagnostics.push(restore_one(&target, &key, &entry, executor));
        }
        self.winning_profiles.clear();
        self.active_macro_set = None;
        self.host_macros_paused = false;
        LinkageUpdate {
            winning_profiles: BTreeMap::new(),
            active_macro_set: None,
            host_macros_paused: false,
            diagnostics,
        }
    }

    fn remove_pid(&mut self, pid: u32) {
        let mut empty_exes = Vec::new();
        for (exe, pids) in &mut self.instances {
            pids.remove(&pid);
            if pids.is_empty() {
                empty_exes.push(exe.clone());
            }
        }
        for exe in empty_exes {
            self.instances.remove(&exe);
        }
    }

    fn sorted_matching_rules_for_running(&self) -> Vec<&LinkageRule> {
        let mut matched: Vec<(usize, &LinkageRule)> = self
            .rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| {
                self.instances
                    .iter()
                    .any(|(exe, pids)| !pids.is_empty() && rule.matches_exe(exe))
            })
            .collect();
        matched.sort_by_key(|(saved_idx, rule)| (Reverse(rule.priority), *saved_idx));
        matched.into_iter().map(|(_, rule)| rule).collect()
    }

    fn sorted_matching_rules_for_focused(&self) -> Vec<&LinkageRule> {
        let Some((_, focused_exe)) = &self.focused else {
            return Vec::new();
        };
        let mut matched: Vec<(usize, &LinkageRule)> = self
            .rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.matches_exe(focused_exe))
            .collect();
        matched.sort_by_key(|(saved_idx, rule)| (Reverse(rule.priority), *saved_idx));
        matched.into_iter().map(|(_, rule)| rule).collect()
    }

    fn reconcile(&mut self, executor: &mut dyn DevicePatchExecutor) -> LinkageUpdate {
        let mut diagnostics = Vec::new();
        let mut new_winners: BTreeMap<LogicalDeviceId, String> = BTreeMap::new();
        let mut desired: BTreeMap<(LogicalDeviceId, SettingKey), (String, SettingValue)> =
            BTreeMap::new();

        // Anti-cheat host macro pause follows the debounced focused window
        // unconditionally: manual pinning overrides Profile selection only,
        // never foreground software-macro pause policy.
        let (focused_macro_set, focused_host_paused) = {
            let focused_rules = self.sorted_matching_rules_for_focused();
            (
                focused_rules
                    .iter()
                    .find_map(|rule| rule.macro_set_id.clone()),
                focused_rules.iter().any(|rule| rule.pause_host_macros),
            )
        };

        if let Some(pinned_id) = &self.pinned_profile_id {
            if let Some(profile) = self.profiles.get(pinned_id) {
                for target in &profile.targets {
                    new_winners.insert(target.logical_device.clone(), profile.id.clone());
                    for setting in &target.settings {
                        desired.insert(
                            (target.logical_device.clone(), setting.key()),
                            (profile.id.clone(), setting.clone()),
                        );
                    }
                }
            }
            self.active_macro_set = self
                .profiles
                .get(pinned_id)
                .and_then(|profile| profile.macro_set_id.clone());
            self.host_macros_paused = focused_host_paused;
        } else {
            // For each bound target, select only ONE winning Profile strictly
            // ordered by (priority DESC, saved_rule_order ASC).
            for rule in self.sorted_matching_rules_for_running() {
                let Some(profile_id) = rule.profile_id.as_deref() else {
                    continue;
                };
                let Some(profile) = self.profiles.get(profile_id) else {
                    continue;
                };
                for target in &profile.targets {
                    if new_winners.contains_key(&target.logical_device) {
                        continue;
                    }
                    new_winners.insert(target.logical_device.clone(), profile.id.clone());
                    for setting in &target.settings {
                        desired.insert(
                            (target.logical_device.clone(), setting.key()),
                            (profile.id.clone(), setting.clone()),
                        );
                    }
                }
            }

            // Foreground macro auto-switch & auto-pause follow the debounced
            // focused window, ordered by (priority DESC, saved_rule_order ASC).
            self.active_macro_set = focused_macro_set;
            self.host_macros_paused = focused_host_paused;
        }

        // 1. Restore only items taken over in this session that the newly
        //    winning Profile(s) no longer cover.
        let removed_keys: Vec<(LogicalDeviceId, SettingKey)> = self
            .takeovers
            .keys()
            .filter(|key| !desired.contains_key(*key))
            .cloned()
            .collect();
        for map_key in removed_keys {
            if let Some(entry) = self.takeovers.remove(&map_key) {
                diagnostics.push(restore_one(&map_key.0, &map_key.1, &entry, executor));
            }
        }

        // 2. Apply desired winning settings. Original value is captured ONLY
        //    on the first takeover of `(target, key)` in this session — never
        //    overwritten when Profile B supersedes Profile A or reverts to A.
        for ((target, key), (profile_id, desired_value)) in desired {
            let map_key = (target.clone(), key.clone());
            if let Some(existing) = self.takeovers.get(&map_key)
                && existing.active_profile_id == profile_id
                && existing.last_verified_value == desired_value
            {
                continue;
            }
            let availability = executor.check_target(&target, &key);
            if availability != TargetAvailability::Ready {
                diagnostics.push(LinkageItemDiagnostic {
                    target,
                    key,
                    state: ApplyState::NotExecuted,
                    restore_status: None,
                    detail: Some(format!("target not ready ({availability:?})")),
                });
                continue;
            }
            match self.takeovers.entry(map_key) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    match executor.read_verified(&target, &key) {
                        Ok(Some(original)) => {
                            let outcome = executor.apply_setting(&target, &desired_value);
                            if outcome.state == ApplyState::Verified
                                && let Some(verified) = outcome.verified_value.clone()
                            {
                                slot.insert(TakeoverEntry {
                                    original_value: original,
                                    last_verified_value: verified,
                                    active_profile_id: profile_id,
                                });
                            }
                            diagnostics.push(LinkageItemDiagnostic {
                                target,
                                key,
                                state: outcome.state,
                                restore_status: None,
                                detail: outcome.detail,
                            });
                        }
                        Ok(None) | Err(_) => {
                            diagnostics.push(LinkageItemDiagnostic {
                                target,
                                key,
                                state: ApplyState::UnverifiedNotRestored,
                                restore_status: None,
                                detail: Some(
                                    "cannot capture verified original value; skipping takeover"
                                        .into(),
                                ),
                            });
                        }
                    }
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    let outcome = executor.apply_setting(&target, &desired_value);
                    if outcome.state == ApplyState::Verified
                        && let Some(verified) = outcome.verified_value.clone()
                    {
                        let existing = slot.get_mut();
                        existing.last_verified_value = verified;
                        existing.active_profile_id = profile_id;
                    }
                    diagnostics.push(LinkageItemDiagnostic {
                        target,
                        key,
                        state: outcome.state,
                        restore_status: None,
                        detail: outcome.detail,
                    });
                }
            }
        }

        self.winning_profiles = new_winners.clone();
        LinkageUpdate {
            winning_profiles: new_winners,
            active_macro_set: self.active_macro_set.clone(),
            host_macros_paused: self.host_macros_paused,
            diagnostics,
        }
    }
}

fn restore_one(
    target: &LogicalDeviceId,
    key: &SettingKey,
    entry: &TakeoverEntry,
    executor: &mut dyn DevicePatchExecutor,
) -> LinkageItemDiagnostic {
    let availability = executor.check_target(target, key);
    if availability != TargetAvailability::Ready {
        return LinkageItemDiagnostic {
            target: target.clone(),
            key: key.clone(),
            state: ApplyState::NotExecuted,
            restore_status: Some(RestoreStatus::SkippedUnavailable(availability)),
            detail: Some(format!(
                "restore skipped without backfill ({availability:?})"
            )),
        };
    }
    match executor.read_verified(target, key) {
        Ok(Some(current)) if current == entry.last_verified_value => {
            let outcome: ApplyOutcome = executor.apply_setting(target, &entry.original_value);
            let restore_status = if outcome.state == ApplyState::Verified {
                RestoreStatus::Restored
            } else {
                RestoreStatus::FailedUnverified
            };
            LinkageItemDiagnostic {
                target: target.clone(),
                key: key.clone(),
                state: outcome.state,
                restore_status: Some(restore_status),
                detail: outcome.detail,
            }
        }
        Ok(Some(_)) => LinkageItemDiagnostic {
            target: target.clone(),
            key: key.clone(),
            state: ApplyState::NotExecuted,
            restore_status: Some(RestoreStatus::SkippedExternalChange),
            detail: Some("external modification detected; stopped restoring".into()),
        },
        Ok(None) | Err(_) => LinkageItemDiagnostic {
            target: target.clone(),
            key: key.clone(),
            state: ApplyState::UnverifiedNotRestored,
            restore_status: Some(RestoreStatus::SkippedUncertain),
            detail: Some("uncertain device state; stopped restoring".into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::{PROFILE_SCHEMA_VERSION, ProfileTarget};
    use rigpanel_plugin_api::{CapabilityError, CapabilityId, DigitalFilter, Setting};

    fn dac() -> LogicalDeviceId {
        LogicalDeviceId::new("test.dac")
    }

    fn mouse() -> LogicalDeviceId {
        LogicalDeviceId::new("test.mouse")
    }

    fn vol_key() -> SettingKey {
        SettingKey::Standard(CapabilityId::AudioDeviceVolume)
    }

    fn filter_key() -> SettingKey {
        SettingKey::Standard(CapabilityId::AudioDigitalFilter)
    }

    fn make_profile(
        id: &str,
        macro_set: Option<&str>,
        targets: Vec<ProfileTarget>,
    ) -> GlobalProfile {
        GlobalProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            id: id.into(),
            name: id.into(),
            description: None,
            macro_set_id: macro_set.map(str::to_owned),
            targets,
        }
    }

    struct FakeExec {
        state: BTreeMap<(LogicalDeviceId, SettingKey), SettingValue>,
        avail: BTreeMap<(LogicalDeviceId, SettingKey), TargetAvailability>,
        uncertain: BTreeSet<(LogicalDeviceId, SettingKey)>,
        writes: Vec<(LogicalDeviceId, SettingValue)>,
    }

    impl FakeExec {
        fn new() -> Self {
            Self {
                state: BTreeMap::new(),
                avail: BTreeMap::new(),
                uncertain: BTreeSet::new(),
                writes: Vec::new(),
            }
        }
    }

    impl DevicePatchExecutor for FakeExec {
        fn check_target(&self, target: &LogicalDeviceId, key: &SettingKey) -> TargetAvailability {
            self.avail
                .get(&(target.clone(), key.clone()))
                .copied()
                .unwrap_or(TargetAvailability::Ready)
        }

        fn read_verified(
            &self,
            target: &LogicalDeviceId,
            key: &SettingKey,
        ) -> Result<Option<SettingValue>, CapabilityError> {
            let k = (target.clone(), key.clone());
            if self.uncertain.contains(&k) {
                return Err(CapabilityError::Unconfirmed);
            }
            Ok(self.state.get(&k).cloned())
        }

        fn apply_setting(
            &mut self,
            target: &LogicalDeviceId,
            value: &SettingValue,
        ) -> ApplyOutcome {
            self.writes.push((target.clone(), value.clone()));
            self.state
                .insert((target.clone(), value.key()), value.clone());
            ApplyOutcome::verified(value.clone())
        }
    }

    #[test]
    fn alt_tab_300ms_debounce_prevents_flicker_and_auto_pauses_host_macros() {
        let mut engine = ForegroundLinkageEngine::new();
        let mut exec = FakeExec::new();
        exec.state.insert(
            (dac(), vol_key()),
            SettingValue::Standard(Setting::DeviceVolume(50)),
        );
        engine.register_profile(make_profile(
            "game",
            Some("game-macros"),
            vec![ProfileTarget {
                logical_device: dac(),
                settings: vec![SettingValue::Standard(Setting::DeviceVolume(80))],
            }],
        ));
        engine.set_rules(
            vec![LinkageRule {
                id: "game_rule".into(),
                name: "Game".into(),
                process_names: vec!["game.exe".into()],
                priority: 10,
                profile_id: Some("game".into()),
                macro_set_id: Some("game-macros".into()),
                pause_host_macros: true,
                enabled: true,
            }],
            &mut exec,
        );

        let t0 = Instant::now();
        // Rapid Alt-Tab to game.exe and back to explorer.exe within 150ms -> zero writes!
        assert!(
            engine
                .on_event(
                    ForegroundEvent::FocusChanged {
                        pid: 100,
                        executable: r"C:\Games\Game.EXE".into(),
                    },
                    t0,
                    &mut exec,
                )
                .is_none()
        );
        assert_eq!(engine.next_deadline(), Some(t0 + FOREGROUND_DEBOUNCE));
        assert!(
            engine
                .advance_to(t0 + Duration::from_millis(299), &mut exec)
                .is_none()
        );
        assert!(exec.writes.is_empty());

        // Bounce back to desktop before 300ms expires.
        engine.on_event(
            ForegroundEvent::FocusChanged {
                pid: 200,
                executable: "explorer.exe".into(),
            },
            t0 + Duration::from_millis(150),
            &mut exec,
        );
        assert_eq!(
            engine.next_deadline(),
            Some(t0 + Duration::from_millis(450))
        );
        let settled = engine
            .advance_to(t0 + Duration::from_millis(450), &mut exec)
            .unwrap();
        assert!(settled.winning_profiles.is_empty());
        assert!(!settled.host_macros_paused);
        assert!(exec.writes.is_empty());

        // Stay on game.exe for full 300ms -> applies profile, macro set, and pauses host macros.
        let t1 = t0 + Duration::from_secs(1);
        engine.on_event(
            ForegroundEvent::FocusChanged {
                pid: 100,
                executable: "Game.exe".into(),
            },
            t1,
            &mut exec,
        );
        let update = engine
            .advance_to(t1 + FOREGROUND_DEBOUNCE, &mut exec)
            .unwrap();
        assert_eq!(
            update.winning_profiles.get(&dac()).map(String::as_str),
            Some("game")
        );
        assert_eq!(update.active_macro_set.as_deref(), Some("game-macros"));
        assert!(update.host_macros_paused);
        assert_eq!(
            exec.state.get(&(dac(), vol_key())),
            Some(&SettingValue::Standard(Setting::DeviceVolume(80)))
        );

        // Alt-Tab out to editor.exe for 300ms -> host macros unpause cleanly.
        let t2 = t1 + Duration::from_secs(1);
        engine.on_event(
            ForegroundEvent::FocusChanged {
                pid: 300,
                executable: "editor.exe".into(),
            },
            t2,
            &mut exec,
        );
        let out = engine
            .advance_to(t2 + FOREGROUND_DEBOUNCE, &mut exec)
            .unwrap();
        assert!(!out.host_macros_paused);
        assert_eq!(out.active_macro_set, None);
    }

    #[test]
    fn priority_saved_order_pin_and_multi_instance_rules() {
        let mut engine = ForegroundLinkageEngine::new();
        let mut exec = FakeExec::new();
        exec.state.insert(
            (dac(), vol_key()),
            SettingValue::Standard(Setting::DeviceVolume(30)),
        );
        for (id, vol) in [
            ("p_first", 40),
            ("p_second", 50),
            ("p_high", 90),
            ("p_pin", 15),
        ] {
            engine.register_profile(make_profile(
                id,
                None,
                vec![ProfileTarget {
                    logical_device: dac(),
                    settings: vec![SettingValue::Standard(Setting::DeviceVolume(vol))],
                }],
            ));
        }
        engine.set_rules(
            vec![
                LinkageRule {
                    id: "first".into(),
                    name: "First".into(),
                    process_names: vec!["a.exe".into()],
                    priority: 5,
                    profile_id: Some("p_first".into()),
                    macro_set_id: None,
                    pause_host_macros: false,
                    enabled: true,
                },
                LinkageRule {
                    id: "second".into(),
                    name: "Second".into(),
                    process_names: vec!["b.exe".into()],
                    priority: 5,
                    profile_id: Some("p_second".into()),
                    macro_set_id: None,
                    pause_host_macros: false,
                    enabled: true,
                },
                LinkageRule {
                    id: "high".into(),
                    name: "High".into(),
                    process_names: vec!["c.exe".into()],
                    priority: 20,
                    profile_id: Some("p_high".into()),
                    macro_set_id: None,
                    pause_host_macros: false,
                    enabled: true,
                },
            ],
            &mut exec,
        );

        let now = Instant::now();
        // b.exe starts first, a.exe starts later; same priority 5 -> saved order (first) wins!
        engine.on_event(
            ForegroundEvent::ProcessStarted {
                pid: 1,
                executable: "b.exe".into(),
            },
            now,
            &mut exec,
        );
        let u = engine
            .on_event(
                ForegroundEvent::ProcessStarted {
                    pid: 2,
                    executable: "a.exe".into(),
                },
                now,
                &mut exec,
            )
            .unwrap();
        assert_eq!(
            u.winning_profiles.get(&dac()).map(String::as_str),
            Some("p_first")
        );

        // Two instances of c.exe start; priority 20 beats 5.
        engine.on_event(
            ForegroundEvent::ProcessStarted {
                pid: 10,
                executable: "c.exe".into(),
            },
            now,
            &mut exec,
        );
        let u = engine
            .on_event(
                ForegroundEvent::ProcessStarted {
                    pid: 11,
                    executable: "c.exe".into(),
                },
                now,
                &mut exec,
            )
            .unwrap();
        assert_eq!(
            u.winning_profiles.get(&dac()).map(String::as_str),
            Some("p_high")
        );

        // First instance of c.exe exits -> rule MUST remain active until last instance exits!
        let u = engine
            .on_event(ForegroundEvent::ProcessExited { pid: 10 }, now, &mut exec)
            .unwrap();
        assert_eq!(
            u.winning_profiles.get(&dac()).map(String::as_str),
            Some("p_high")
        );

        // Manual pin beats even priority-20 auto rule; unpin re-evaluates to p_high.
        let pinned = engine.pin_profile("p_pin", &mut exec);
        assert_eq!(
            pinned.winning_profiles.get(&dac()).map(String::as_str),
            Some("p_pin")
        );
        assert_eq!(
            exec.state.get(&(dac(), vol_key())),
            Some(&SettingValue::Standard(Setting::DeviceVolume(15)))
        );

        let unpinned = engine.unpin_profile(&mut exec);
        assert_eq!(
            unpinned.winning_profiles.get(&dac()).map(String::as_str),
            Some("p_high")
        );

        // Last instance of c.exe exits -> falls back to p_first.
        let after_c = engine
            .on_event(ForegroundEvent::ProcessExited { pid: 11 }, now, &mut exec)
            .unwrap();
        assert_eq!(
            after_c.winning_profiles.get(&dac()).map(String::as_str),
            Some("p_first")
        );
    }

    #[test]
    fn first_takeover_capture_partial_restore_external_change_and_no_backfill() {
        let mut engine = ForegroundLinkageEngine::new();
        let mut exec = FakeExec::new();
        exec.state.insert(
            (dac(), vol_key()),
            SettingValue::Standard(Setting::DeviceVolume(50)),
        );
        exec.state.insert(
            (dac(), filter_key()),
            SettingValue::Standard(Setting::DigitalFilter(DigitalFilter::FastLl)),
        );
        exec.state.insert(
            (mouse(), vol_key()),
            SettingValue::Standard(Setting::DeviceVolume(20)),
        );

        engine.register_profile(make_profile(
            "prof_a",
            None,
            vec![ProfileTarget {
                logical_device: dac(),
                settings: vec![
                    SettingValue::Standard(Setting::DeviceVolume(40)),
                    SettingValue::Standard(Setting::DigitalFilter(DigitalFilter::SlowLl)),
                ],
            }],
        ));
        engine.register_profile(make_profile(
            "prof_b",
            None,
            vec![ProfileTarget {
                logical_device: dac(),
                settings: vec![SettingValue::Standard(Setting::DeviceVolume(70))],
            }],
        ));
        engine.set_rules(
            vec![
                LinkageRule {
                    id: "rule_a".into(),
                    name: "A".into(),
                    process_names: vec!["a.exe".into()],
                    priority: 1,
                    profile_id: Some("prof_a".into()),
                    macro_set_id: None,
                    pause_host_macros: false,
                    enabled: true,
                },
                LinkageRule {
                    id: "rule_b".into(),
                    name: "B".into(),
                    process_names: vec!["b.exe".into()],
                    priority: 10,
                    profile_id: Some("prof_b".into()),
                    macro_set_id: None,
                    pause_host_macros: false,
                    enabled: true,
                },
            ],
            &mut exec,
        );

        let now = Instant::now();
        engine.on_event(
            ForegroundEvent::ProcessStarted {
                pid: 1,
                executable: "a.exe".into(),
            },
            now,
            &mut exec,
        );
        assert_eq!(
            exec.state.get(&(dac(), vol_key())),
            Some(&SettingValue::Standard(Setting::DeviceVolume(40)))
        );
        assert_eq!(
            exec.state.get(&(dac(), filter_key())),
            Some(&SettingValue::Standard(Setting::DigitalFilter(
                DigitalFilter::SlowLl
            )))
        );

        // B beats A: B covers ONLY volume, so filter is restored to FastLl while
        // volume keeps FIRST-captured original (50), not A's value (40)!
        engine.on_event(
            ForegroundEvent::ProcessStarted {
                pid: 2,
                executable: "b.exe".into(),
            },
            now,
            &mut exec,
        );
        assert_eq!(
            exec.state.get(&(dac(), vol_key())),
            Some(&SettingValue::Standard(Setting::DeviceVolume(70)))
        );
        assert_eq!(
            exec.state.get(&(dac(), filter_key())),
            Some(&SettingValue::Standard(Setting::DigitalFilter(
                DigitalFilter::FastLl
            )))
        );
        assert_eq!(
            engine
                .takeovers()
                .get(&(dac(), vol_key()))
                .map(|e| &e.original_value),
            Some(&SettingValue::Standard(Setting::DeviceVolume(50)))
        );

        // B exits -> re-evaluates to A, original volume remains 50!
        engine.on_event(ForegroundEvent::ProcessExited { pid: 2 }, now, &mut exec);
        assert_eq!(
            exec.state.get(&(dac(), vol_key())),
            Some(&SettingValue::Standard(Setting::DeviceVolume(40)))
        );
        assert_eq!(
            engine
                .takeovers()
                .get(&(dac(), vol_key()))
                .map(|e| &e.original_value),
            Some(&SettingValue::Standard(Setting::DeviceVolume(50)))
        );

        // External modification on volume, uncertain state on filter -> shutdown
        // MUST NOT overwrite either item and must report diagnostics honestly!
        exec.state.insert(
            (dac(), vol_key()),
            SettingValue::Standard(Setting::DeviceVolume(66)),
        );
        exec.uncertain.insert((dac(), filter_key()));
        let shutdown = engine.shutdown(&mut exec);
        assert_eq!(
            exec.state.get(&(dac(), vol_key())),
            Some(&SettingValue::Standard(Setting::DeviceVolume(66)))
        );
        assert!(
            shutdown
                .diagnostics
                .iter()
                .any(|d| d.restore_status == Some(RestoreStatus::SkippedExternalChange))
        );
        assert!(
            shutdown
                .diagnostics
                .iter()
                .any(|d| d.restore_status == Some(RestoreStatus::SkippedUncertain))
        );

        // Disconnect / suspend drop takeovers with ZERO writes and ZERO backfill.
        exec.uncertain.clear();
        exec.writes.clear();
        engine.on_event(
            ForegroundEvent::ProcessStarted {
                pid: 3,
                executable: "a.exe".into(),
            },
            now,
            &mut exec,
        );
        let writes_before = exec.writes.len();
        engine.on_device_disconnected(&dac());
        assert!(engine.takeovers().is_empty());
        assert_eq!(exec.writes.len(), writes_before);

        engine.on_system_suspend();
        assert!(engine.takeovers().is_empty());
        let after_suspend_shutdown = engine.shutdown(&mut exec);
        assert!(after_suspend_shutdown.diagnostics.is_empty());
        assert_eq!(exec.writes.len(), writes_before);
    }

    #[test]
    fn converts_device_foreground_events_to_normalized_focus_changed() {
        let from_name = convert_device_foreground_event(rigpanel_devices::ForegroundEvent {
            process_id: 42,
            image_path: Some(std::path::PathBuf::from(r"C:\Games\Ignored.EXE")),
            image_name: Some("TargetGame.EXE".into()),
        });
        assert_eq!(
            from_name,
            ForegroundEvent::FocusChanged {
                pid: 42,
                executable: "targetgame.exe".into(),
            }
        );

        let from_path = convert_device_foreground_event(rigpanel_devices::ForegroundEvent {
            process_id: 77,
            image_path: Some(std::path::PathBuf::from(r"C:\Program Files\App\Tool.EXE")),
            image_name: None,
        });
        assert_eq!(
            from_path,
            ForegroundEvent::FocusChanged {
                pid: 77,
                executable: "tool.exe".into(),
            }
        );

        let empty = convert_device_foreground_event(rigpanel_devices::ForegroundEvent {
            process_id: 9,
            image_path: None,
            image_name: None,
        });
        assert_eq!(
            empty,
            ForegroundEvent::FocusChanged {
                pid: 9,
                executable: String::new(),
            }
        );

        assert_eq!(
            convert_device_foreground_notification(ForegroundNotification::ProcessExited {
                process_id: 1234,
            }),
            ForegroundEvent::ProcessExited { pid: 1234 }
        );
        assert_eq!(
            convert_device_foreground_notification(ForegroundNotification::FocusChanged(
                rigpanel_devices::ForegroundEvent {
                    process_id: 55,
                    image_path: Some(std::path::PathBuf::from(r"C:\App\Demo.exe")),
                    image_name: Some("Demo.exe".into()),
                }
            )),
            ForegroundEvent::FocusChanged {
                pid: 55,
                executable: "demo.exe".into(),
            }
        );
    }

    #[test]
    fn pinned_profile_preserves_foreground_anti_cheat_host_macro_pause() {
        let mut engine = ForegroundLinkageEngine::new();
        let mut exec = FakeExec::new();
        exec.state.insert(
            (dac(), vol_key()),
            SettingValue::Standard(Setting::DeviceVolume(40)),
        );
        engine.register_profile(make_profile(
            "pinned",
            Some("pinned-macros"),
            vec![ProfileTarget {
                logical_device: dac(),
                settings: vec![SettingValue::Standard(Setting::DeviceVolume(75))],
            }],
        ));
        engine.register_profile(make_profile(
            "game",
            Some("game-macros"),
            vec![ProfileTarget {
                logical_device: dac(),
                settings: vec![SettingValue::Standard(Setting::DeviceVolume(90))],
            }],
        ));
        engine.set_rules(
            vec![LinkageRule {
                id: "anticheat_game".into(),
                name: "Anti-Cheat Game".into(),
                process_names: vec!["anticheat.exe".into()],
                priority: 100,
                profile_id: Some("game".into()),
                macro_set_id: Some("game-macros".into()),
                pause_host_macros: true,
                enabled: true,
            }],
            &mut exec,
        );

        let t0 = Instant::now();
        engine.on_event(
            ForegroundEvent::FocusChanged {
                pid: 4242,
                executable: "anticheat.exe".into(),
            },
            t0,
            &mut exec,
        );
        let before_pin = engine
            .advance_to(t0 + FOREGROUND_DEBOUNCE, &mut exec)
            .unwrap();
        assert!(before_pin.host_macros_paused);
        assert_eq!(
            before_pin.winning_profiles.get(&dac()).map(String::as_str),
            Some("game")
        );

        // Pin overrides profile & macro-set selection ONLY; anti-cheat host pause stays active!
        let pinned = engine.pin_profile("pinned", &mut exec);
        assert_eq!(
            pinned.winning_profiles.get(&dac()).map(String::as_str),
            Some("pinned")
        );
        assert_eq!(pinned.active_macro_set.as_deref(), Some("pinned-macros"));
        assert!(pinned.host_macros_paused);
        assert!(engine.host_macros_paused());

        // Switching focus to editor while still pinned lifts the anti-cheat pause.
        let t1 = t0 + Duration::from_secs(1);
        engine.on_event(
            ForegroundEvent::FocusChanged {
                pid: 99,
                executable: "editor.exe".into(),
            },
            t1,
            &mut exec,
        );
        let after_alt_tab = engine
            .advance_to(t1 + FOREGROUND_DEBOUNCE, &mut exec)
            .unwrap();
        assert_eq!(
            after_alt_tab
                .winning_profiles
                .get(&dac())
                .map(String::as_str),
            Some("pinned")
        );
        assert!(!after_alt_tab.host_macros_paused);
    }
}
