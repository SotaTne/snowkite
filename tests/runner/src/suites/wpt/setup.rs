//! WPT revision loading and git checkout synchronization.

use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::config::WptSuiteConfig;
use crate::infra::{fs as xfs, git};

#[derive(Debug, Deserialize)]
struct WptRevision {
    revision: String,
}

pub fn load_revision(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Err(format!(
            "{} not found; run `cargo xtask sync` first",
            path.display()
        ));
    }
    let raw =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    parse_revision(&raw)
}

pub fn parse_revision(raw: &str) -> Result<String, String> {
    let parsed: WptRevision =
        serde_json::from_str(raw).map_err(|e| format!("invalid wpt-revision.json: {e}"))?;
    if parsed.revision.len() != 40 || !parsed.revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid 40-char WPT revision SHA: `{}`",
            parsed.revision
        ));
    }
    Ok(parsed.revision)
}

pub fn ensure_setup(
    root: &Path,
    wpt_cfg: &WptSuiteConfig,
    wpt_dir: &Path,
    revision: &str,
    force: bool,
) -> Result<bool, String> {
    if !force && git::head_sha(wpt_dir).as_deref() == Some(revision) {
        return Ok(true);
    }
    if force {
        xfs::reset_dir(wpt_dir)?;
    }
    git::fetch_commit("wpt-setup", &wpt_cfg.repo, revision, wpt_dir, root)?;
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_parser_validates_40_hex_sha() {
        let ok = r#"{"revision": "6efb1b12b95725c026cb1f5a451138345cfca937"}"#;
        assert_eq!(
            parse_revision(ok).unwrap(),
            "6efb1b12b95725c026cb1f5a451138345cfca937"
        );
        assert!(parse_revision(r#"{"revision": "short"}"#).is_err());
    }
}
