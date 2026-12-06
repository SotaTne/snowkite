//! Shared allow-list loading and filtering for upstream test suites.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AllowListEntry {
    Name(String),
    File { file: String },
    Path { path: String },
}

impl AllowListEntry {
    fn into_name(self) -> String {
        match self {
            Self::Name(s) | Self::File { file: s } | Self::Path { path: s } => s,
        }
    }
}

/// Load a JSON allow-list (`pw-tests.json`, `wpt-tests.json`, `pptr-tests.json`).
pub fn load_allow_list(path: &Path) -> Result<Vec<String>, String> {
    if !path.exists() {
        return Err(format!(
            "{} not found; run `cargo xtask sync` first",
            path.display()
        ));
    }
    let raw =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    parse_allow_list(&raw)
}

pub fn parse_allow_list(raw: &str) -> Result<Vec<String>, String> {
    let entries: Vec<AllowListEntry> =
        serde_json::from_str(raw).map_err(|e| format!("invalid test allow-list JSON: {e}"))?;
    Ok(entries.into_iter().map(AllowListEntry::into_name).collect())
}

/// Filter `allow_list` by an optional substring filter and/or explicit item names.
pub fn select_items(
    allow_list: &[String],
    filter: Option<&str>,
    requested: &[String],
) -> Vec<String> {
    let want: Option<HashSet<&str>> = if requested.is_empty() {
        None
    } else {
        Some(requested.iter().map(String::as_str).collect())
    };
    allow_list
        .iter()
        .filter(|item| filter.is_none_or(|sub| item.contains(sub)))
        .filter(|item| want.as_ref().is_none_or(|set| set.contains(item.as_str())))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_list_parses_strings_file_and_path_objects() {
        let raw = r#"[
            "page-basic.spec.ts",
            {"file": "page-evaluate.spec.ts", "only": ["smoke"]},
            {"path": "/dom/nodes/CharacterData-data.html"}
        ]"#;
        let parsed = parse_allow_list(raw).unwrap();
        assert_eq!(
            parsed,
            vec![
                "page-basic.spec.ts",
                "page-evaluate.spec.ts",
                "/dom/nodes/CharacterData-data.html",
            ]
        );

        assert_eq!(
            select_items(&parsed, Some("eval"), &[]),
            vec!["page-evaluate.spec.ts"]
        );
        assert_eq!(
            select_items(&parsed, None, &["page-basic.spec.ts".to_string()]),
            vec!["page-basic.spec.ts"]
        );
    }
}
