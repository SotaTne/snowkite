use std::fs;
use std::path::Path;

use crate::actions::fs as xfs;
use crate::config;

pub fn run(root: &Path) -> Result<(), String> {
    let cfg = config::read_upstream(root)?;
    let core_dir = root.join("vendor/kitesurf-core");
    let crates_dir = root.join("vendor/crates");
    let patches = xfs::list_patches(&root.join("patches/kitesurf-core"))?;

    println!("Upstream repo : {}", cfg.repo);
    println!("Pinned tag    : {}", cfg.tag);
    println!(
        "kitesurf-core : {}",
        if core_dir.exists() {
            "materialised"
        } else {
            "not synced (run `cargo xtask sync`)"
        }
    );
    let crate_count = if crates_dir.exists() {
        fs::read_dir(&crates_dir).map(|rd| rd.count()).unwrap_or(0)
    } else {
        0
    };
    println!("Vendor crates : {crate_count}");
    println!("Core patches  : {}", patches.len());
    Ok(())
}
