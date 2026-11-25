use std::fs;
use std::path::Path;

use crate::actions::fs as xfs;
use crate::config::{self, CopySource};

pub fn run(root: &Path) -> Result<(), String> {
    let manifest = config::read_upstream(root)?;
    let src = &manifest.upstream;
    let lock = config::read_lock(root)?;

    println!("Upstream repo : {}", src.repo);
    println!("Pinned tag    : {}", src.tag);
    match lock {
        Some(l) if l.repo == src.repo && l.tag == src.tag => {
            println!("Locked commit : {}", l.commit);
        }
        Some(l) => {
            println!(
                "Locked commit : {} (STALE: locked {} != configured {})",
                l.commit, l.tag, src.tag
            );
        }
        None => {
            println!("Locked commit : (unlocked — run `cargo xtask lock`)");
        }
    }

    let mut disallowed_patches = Vec::new();
    println!("Vendor entries:");
    for (name, entry) in &manifest.vendor.copy {
        let dest_rel = manifest.vendor.resolve_copy_dest(name, entry);
        let dest_abs = root.join(&dest_rel);
        let patches_rel = manifest.vendor.resolve_patches_dir(name);
        let patch_count = xfs::list_patches(&root.join(&patches_rel))?.len();
        let base = match &entry.from {
            CopySource::Dir(_) => {
                if dest_abs.exists() {
                    "synced".to_string()
                } else {
                    "missing".to_string()
                }
            }
            CopySource::Files(files) => {
                let present = files
                    .iter()
                    .filter(|f| f.file_name().is_some_and(|n| dest_abs.join(n).exists()))
                    .count();
                format!("{present}/{} files", files.len())
            }
        };
        let state = if patch_count > 0 && !entry.allow_patches {
            disallowed_patches.push(format!(
                "`{name}` has {patch_count} patch(es) in {}, but `allow_patches` is false",
                patches_rel.display()
            ));
            format!("{base}, {patch_count} DISALLOWED")
        } else if patch_count > 0 {
            format!("{base}, {patch_count} patch(es)")
        } else {
            base
        };
        println!("  - {name:<18} {state:<18} ({})", dest_rel.display());
    }

    if !disallowed_patches.is_empty() {
        return Err(format!(
            "disallowed vendor patches detected:\n  - {}",
            disallowed_patches.join("\n  - ")
        ));
    }

    for (name, patched) in &manifest.vendor.patched_crates_io {
        let dest_rel = manifest.vendor.resolve_crates_dest(name, patched);
        let dest_abs = root.join(&dest_rel);
        let count = if dest_abs.exists() {
            fs::read_dir(&dest_abs).map(|rd| rd.count()).unwrap_or(0)
        } else {
            0
        };
        println!(
            "  - {name:<18} {:<18} ({})",
            format!("{count} crates"),
            dest_rel.display()
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_fails_when_disallowed_patch_exists() {
        let dir =
            std::env::temp_dir().join(format!("snowkite-xtask-status-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("patches/dom-shim")).unwrap();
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
        fs::write(
            dir.join("patches/dom-shim/0001-forbidden.patch"),
            "diff --git a/a b/a\n",
        )
        .unwrap();

        let err = run(&dir).unwrap_err();
        assert!(
            err.contains("disallowed vendor patches") && err.contains("dom-shim"),
            "unexpected error: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
