use std::fs;
use std::path::Path;

use crate::actions::{fs as xfs, git};
use crate::cli::{PatchArgs, PatchCommand};

pub fn run(root: &Path, args: PatchArgs) -> Result<(), String> {
    match args.command {
        PatchCommand::Export => export(root),
    }
}

fn export(root: &Path) -> Result<(), String> {
    let core_dir = root.join("vendor/kitesurf-core");
    if !core_dir.join(".git").exists() {
        return Err(
            "vendor/kitesurf-core is not materialised; run `cargo xtask sync` first".into(),
        );
    }

    let out_dir = root.join("patches/kitesurf-core");
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("failed to create {}: {e}", out_dir.display()))?;

    for old in xfs::list_patches(&out_dir)? {
        fs::remove_file(&old).map_err(|e| format!("failed to remove {}: {e}", old.display()))?;
    }

    git::format_patches(&core_dir, "upstream-base", &out_dir)?;

    let exported = xfs::list_patches(&out_dir)?;
    println!(
        "Exported {} patch(es) to {}",
        exported.len(),
        out_dir.display()
    );
    Ok(())
}
