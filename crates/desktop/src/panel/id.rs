//! Shared safe entry ID generation for Profiles, Linkage Rules, and Macros.

/// Derive a deterministic, filesystem-safe lowercase entry ID (`[a-z0-9_-]`)
/// that does not collide with `existing` or reserved store filenames.
pub(in crate::panel) fn generate_safe_id(
    prefix: &str,
    fallback: &str,
    existing: &[String],
) -> String {
    let base: String = prefix
        .chars()
        .flat_map(|ch| ch.to_lowercase())
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = base.trim_matches(|ch| ch == '-' || ch == '_');
    let stem = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    let stem: String = stem.chars().take(36).collect();
    let reserved = |candidate: &str| candidate == "linkage-rules";
    if !reserved(&stem)
        && !existing.iter().any(|id| id == &stem)
        && rigpanel_platform::profiles::valid_safe_entry_id(&stem)
    {
        return stem;
    }
    for index in 2..=999 {
        let candidate = format!("{stem}-{index}");
        if !reserved(&candidate)
            && !existing.iter().any(|id| id == &candidate)
            && rigpanel_platform::profiles::valid_safe_entry_id(&candidate)
        {
            return candidate;
        }
    }
    format!("{fallback}-new")
}

#[cfg(test)]
mod tests {
    use super::generate_safe_id;

    #[test]
    fn generates_safe_unique_ids_and_avoids_reserved_stem() {
        assert_eq!(generate_safe_id("FPS Arena!", "profile", &[]), "fps-arena");
        assert_eq!(generate_safe_id("中文标题", "profile", &[]), "profile");
        assert_eq!(
            generate_safe_id("FPS Arena!", "profile", &["fps-arena".into()]),
            "fps-arena-2"
        );
        assert_eq!(
            generate_safe_id("linkage-rules", "profile", &[]),
            "linkage-rules-2"
        );
    }
}
