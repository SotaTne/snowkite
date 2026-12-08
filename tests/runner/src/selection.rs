//! Shared allow-list loading and filtering for upstream test suites.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// 1-indexed shard selector (`INDEX/TOTAL`, e.g. `1/8`) shared across `pw` and `wpt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardSpec {
    pub index: usize,
    pub total: usize,
}

impl fmt::Display for ShardSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.index, self.total)
    }
}

impl FromStr for ShardSpec {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let (left, right) = raw
            .trim()
            .split_once('/')
            .ok_or_else(|| format!("invalid shard `{raw}`: expected INDEX/TOTAL (e.g. 1/8)"))?;
        let index: usize = left
            .parse()
            .map_err(|_| format!("invalid shard index `{left}` in `{raw}`"))?;
        let total: usize = right
            .parse()
            .map_err(|_| format!("invalid shard total `{right}` in `{raw}`"))?;
        if total == 0 {
            return Err(format!("invalid shard `{raw}`: total must be >= 1"));
        }
        if index == 0 || index > total {
            return Err(format!(
                "invalid shard `{raw}`: index must be in 1..={total}"
            ));
        }
        Ok(Self { index, total })
    }
}

/// Partition `items` deterministically across shards using stride (round-robin)
/// assignment (`i % total == index - 1`) so heavy directories spread evenly.
pub fn apply_shard(items: &[String], shard: ShardSpec) -> Vec<String> {
    items
        .iter()
        .enumerate()
        .filter(|(i, _)| i % shard.total == shard.index - 1)
        .map(|(_, item)| item.clone())
        .collect()
}

/// Resolve worker concurrency: `None` or `Some(0)` automatically uses the host's
/// maximum logical CPU count (`available_parallelism`).
pub fn resolve_jobs(jobs: Option<usize>) -> usize {
    match jobs {
        Some(n) if n > 0 => n,
        _ => std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
    }
}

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

    #[test]
    fn shard_spec_parses_valid_and_rejects_out_of_bounds() {
        assert_eq!(
            "1/8".parse::<ShardSpec>().unwrap(),
            ShardSpec { index: 1, total: 8 }
        );
        assert_eq!(
            "8/8".parse::<ShardSpec>().unwrap(),
            ShardSpec { index: 8, total: 8 }
        );
        assert!("0/8".parse::<ShardSpec>().is_err());
        assert!("9/8".parse::<ShardSpec>().is_err());
        assert!("1/0".parse::<ShardSpec>().is_err());
        assert!("abc".parse::<ShardSpec>().is_err());
    }

    #[test]
    fn stride_sharding_partitions_all_items_disjointly_and_evenly() {
        let items: Vec<String> = (0..25).map(|i| format!("/area/test-{i}.html")).collect();
        let total = 4;
        let mut combined = Vec::new();
        for index in 1..=total {
            let part = apply_shard(&items, ShardSpec { index, total });
            assert!((6..=7).contains(&part.len()));
            combined.extend(part);
        }
        assert_eq!(combined.len(), items.len());
        let unique: HashSet<_> = combined.iter().collect();
        assert_eq!(unique.len(), items.len());
    }

    #[test]
    fn resolve_jobs_uses_explicit_or_auto_parallelism() {
        assert_eq!(resolve_jobs(Some(3)), 3);
        assert!(resolve_jobs(None) >= 1);
        assert!(resolve_jobs(Some(0)) >= 1);
    }
}
