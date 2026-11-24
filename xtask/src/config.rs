use std::fs;
use std::path::{Path, PathBuf};

pub struct UpstreamConfig {
    pub repo: String,
    pub tag: String,
}

pub fn repo_root() -> Result<PathBuf, String> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "failed to resolve repository root".to_string())
}

pub fn read_upstream(root: &Path) -> Result<UpstreamConfig, String> {
    let path = root.join("upstream.toml");
    let content =
        fs::read_to_string(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;

    let mut repo = None;
    let mut tag = None;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"').to_string();
            match key {
                "repo" => repo = Some(val),
                "tag" => tag = Some(val),
                _ => {}
            }
        }
    }

    Ok(UpstreamConfig {
        repo: repo.ok_or("missing `repo` in upstream.toml")?,
        tag: tag.ok_or("missing `tag` in upstream.toml")?,
    })
}
