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

    println!("Vendor entries:");
    for (name, entry) in &manifest.vendor.copy {
        let dest_rel = manifest.vendor.resolve_copy_dest(name, entry);
        let dest_abs = root.join(&dest_rel);
        let patch_count =
            xfs::list_patches(&root.join(manifest.vendor.resolve_patches_dir(name)))?.len();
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
        let state = if patch_count > 0 {
            format!("{base}, {patch_count} patch(es)")
        } else {
            base
        };
        println!("  - {name:<18} {state:<18} ({})", dest_rel.display());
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
