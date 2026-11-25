use std::fs;
use std::path::Path;

use crate::actions::{fs as xfs, git};
use crate::cli::{PatchArgs, PatchCommand};
use crate::config;

pub fn run(root: &Path, args: PatchArgs) -> Result<(), String> {
    match args.command {
        PatchCommand::Export { target } => export(root, target.as_deref()),
    }
}

fn export(root: &Path, filter: Option<&str>) -> Result<(), String> {
    let manifest = config::read_upstream(root)?;
    let targets: Vec<_> = manifest
        .vendor
        .copy
        .iter()
        .filter(|(name, entry)| match filter {
            Some(wanted) => name.as_str() == wanted,
            None => root
                .join(manifest.vendor.resolve_copy_dest(name, entry))
                .join(".git")
                .exists(),
        })
        .collect();

    if targets.is_empty() {
        return match filter {
            Some(name) => Err(format!(
                "unknown [vendor.copy] entry `{name}` in upstream.toml"
            )),
            None => Err("no git-initialised vendor entries found to export patches from".into()),
        };
    }

    for (name, entry) in targets {
        if !entry.allow_patches {
            return Err(format!(
                "cannot export patches for `{name}`: `allow_patches` is false in upstream.toml"
            ));
        }

        let dest_rel = manifest.vendor.resolve_copy_dest(name, entry);
        let dest_abs = root.join(&dest_rel);
        if !dest_abs.join(".git").exists() {
            return Err(format!(
                "{} is not a git repo (no upstream-base tag); run `git init` or add initial patches first",
                dest_rel.display()
            ));
        }

        let patches_rel = manifest.vendor.resolve_patches_dir(name);
        let out_dir = root.join(&patches_rel);
        fs::create_dir_all(&out_dir)
            .map_err(|e| format!("failed to create {}: {e}", out_dir.display()))?;

        for old in xfs::list_patches(&out_dir)? {
            fs::remove_file(&old)
                .map_err(|e| format!("failed to remove {}: {e}", old.display()))?;
        }

        git::format_patches(&dest_abs, "upstream-base", &out_dir)?;
        let exported = xfs::list_patches(&out_dir)?;
        println!(
            "[{name}] Exported {} patch(es) -> {}",
            exported.len(),
            patches_rel.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_export_rejects_copy_only_entry() {
        let dir = std::env::temp_dir().join(format!(
            "snowkite-xtask-patch-export-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("upstream.toml"),
            r#"
[upstream]
repo = "https://example.com/repo.git"
tag = "v1.0.0"

[vendor.copy]
dom-shim = { from = "packages/dom-shim" }
"#,
        )
        .unwrap();

        let err = export(&dir, Some("dom-shim")).unwrap_err();
        assert!(
            err.contains("allow_patches"),
            "expected allow_patches error, got: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
