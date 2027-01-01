//! Shared user-facing detail sanitizer so internal Rust/worker/protocol
//! identifiers never leak into player-facing macro or profile diagnostics.

const INTERNAL_JARGON_TOKENS: &[&str] = &[
    "GrantClass",
    "HostOSBackend",
    "WorkerFence",
    "onboard_macro",
    "CompareAndCommit",
    "ReadbackRule",
    "SendInput",
    "rigpanel-worker",
    "target not ready",
];

/// Returns `Some(detail)` only when `detail` contains plain Chinese copy and
/// does not contain any internal implementation or worker identifiers.
pub(super) fn sanitize_user_detail(detail: &str) -> Option<&str> {
    let has_chinese = detail
        .chars()
        .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch));
    let has_internal = INTERNAL_JARGON_TOKENS
        .iter()
        .any(|needle| detail.contains(needle));
    (has_chinese && !has_internal).then_some(detail)
}

#[cfg(test)]
mod tests {
    use super::sanitize_user_detail;

    #[test]
    fn passes_plain_chinese_and_blocks_internal_tokens() {
        assert_eq!(
            sanitize_user_detail("目标设备正在休眠，已安全跳过"),
            Some("目标设备正在休眠，已安全跳过")
        );
        assert_eq!(sanitize_user_detail("plain english detail"), None);
        assert_eq!(sanitize_user_detail("缺少 rigpanel-worker 授权"), None);
        assert_eq!(sanitize_user_detail("缺少 GrantClass::Onboard 权限"), None);
        assert_eq!(sanitize_user_detail("失败：target not ready"), None);
        assert_eq!(sanitize_user_detail("拒绝回退到 HostOSBackend"), None);
    }
}
