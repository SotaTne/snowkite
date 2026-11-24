use std::fs;
use std::path::{Path, PathBuf};

use crate::actions::{crates_io, fs as xfs, git};
use crate::cli::SyncArgs;
use crate::config::{self, UpstreamLock};

pub fn run(root: &Path, args: SyncArgs) -> Result<(), String> {
    let cache_dir = root.join(".xtask-cache");
    let upstream_dir = cache_dir.join("kitesurf");
    let crate_cache_dir = cache_dir.join("crates");
    fs::create_dir_all(&crate_cache_dir).map_err(|e| format!("failed to create cache dir: {e}"))?;

    let lock = resolve_lock(root, &args, &upstream_dir)?;

    println!(
        "==> Materialising vendor/kitesurf-core ({} @ {})",
        lock.tag,
        &lock.commit[..12]
    );
    sync_kitesurf_core(root, &upstream_dir)?;

    println!("==> Materialising vendor/crates/* from upstream scripts/patches/");
    let count = sync_vendor_crates(root, &upstream_dir, &crate_cache_dir)?;

    if !args.skip_tests {
        println!("==> Syncing upstream Playwright test expectations -> tests/upstream/");
        sync_upstream_tests(root, &upstream_dir)?;
    }

    println!(
        "Synced {} @ {} ({count} vendor crates materialised).",
        lock.tag,
        &lock.commit[..12]
    );
    Ok(())
}

fn resolve_lock(root: &Path, args: &SyncArgs, upstream_dir: &Path) -> Result<UpstreamLock, String> {
    if args.frozen {
        let lock = config::read_lock(root)?
            .ok_or("upstream.lock is required with --frozen; run `cargo xtask lock`")?;
        let commit = git::fetch_tag(&lock.repo, &lock.tag, upstream_dir)?;
        if commit != lock.commit {
            return Err(format!(
                "tag `{}` resolved to {commit}, expected locked commit {}",
                lock.tag, lock.commit
            ));
        }
        return Ok(lock);
    }

    let cfg = config::read_upstream(root)?;
    let commit = git::fetch_tag(&cfg.repo, &cfg.tag, upstream_dir)?;
    let resolved = UpstreamLock {
        repo: cfg.repo,
        tag: cfg.tag,
        commit,
    };

    if args.locked {
        let existing =
            config::read_lock(root)?.ok_or("upstream.lock is missing; run `cargo xtask lock`")?;
        if existing != resolved {
            return Err(format!(
                "upstream.lock is out of sync with upstream.toml (locked {} @ {}, resolved {} @ {}); run `cargo xtask lock`",
                existing.tag, existing.commit, resolved.tag, resolved.commit
            ));
        }
        return Ok(existing);
    }

    // Default (`uv sync` semantics): keep upstream.lock up to date with upstream.toml.
    if config::read_lock(root)?.as_ref() != Some(&resolved) {
        config::write_lock(root, &resolved)?;
        println!(
            "==> Updated upstream.lock ({} @ {})",
            resolved.tag,
            &resolved.commit[..12]
        );
    }
    Ok(resolved)
}

fn sync_kitesurf_core(root: &Path, upstream_dir: &Path) -> Result<(), String> {
    let src_core = upstream_dir.join("packages/core");
    let dst_core = root.join("vendor/kitesurf-core");
    if dst_core.exists() {
        fs::remove_dir_all(&dst_core)
            .map_err(|e| format!("failed to clear {}: {e}", dst_core.display()))?;
    }
    // Skip wasm-only `.cargo/config.toml` (-Zbuild-std) and build artifacts.
    xfs::copy_dir_filtered(&src_core, &dst_core, &[".cargo", "target", "pkg"])
        .map_err(|e| format!("failed to copy packages/core: {e}"))?;

    git::init_base(&dst_core, "upstream-base")?;

    let patches = xfs::list_patches(&root.join("patches/kitesurf-core"))?;
    if !patches.is_empty() {
        println!("    Applying {} Snowkite core patch(es)...", patches.len());
        git::apply_patches(&dst_core, &patches)?;
    }
    Ok(())
}

fn sync_vendor_crates(
    root: &Path,
    upstream_dir: &Path,
    crate_cache_dir: &Path,
) -> Result<usize, String> {
    let patches_root = upstream_dir.join("scripts/patches");
    let vendor_crates = root.join("vendor/crates");
    if vendor_crates.exists() {
        fs::remove_dir_all(&vendor_crates)
            .map_err(|e| format!("failed to clear {}: {e}", vendor_crates.display()))?;
    }
    fs::create_dir_all(&vendor_crates)
        .map_err(|e| format!("failed to create {}: {e}", vendor_crates.display()))?;

    let mut entries: Vec<PathBuf> = fs::read_dir(&patches_root)
        .map_err(|e| format!("failed to read {}: {e}", patches_root.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    entries.sort();

    let mut count = 0;
    for patch_dir in entries {
        let dir_name = patch_dir
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("invalid directory name in scripts/patches")?;

        let Some((crate_name, version)) = crates_io::split_crate_dir(dir_name) else {
            // Non-crate patch directories (e.g. `playwright`, `puppeteer`).
            continue;
        };

        let patches = xfs::list_patches(&patch_dir)?;
        if patches.is_empty() {
            continue;
        }

        let tarball = crates_io::download_crate(crate_name, version, crate_cache_dir)?;
        crates_io::extract_crate(&tarball, &vendor_crates)?;

        let crate_dir = vendor_crates.join(dir_name);
        if !crate_dir.exists() {
            return Err(format!(
                "expected extracted crate directory {}",
                crate_dir.display()
            ));
        }

        git::init_base(&crate_dir, "vendor-base")?;
        git::apply_patches(&crate_dir, &patches)?;
        crates_io::stamp_empty_workspace(&crate_dir)?;
        count += 1;
    }

    Ok(count)
}

fn sync_upstream_tests(root: &Path, upstream_dir: &Path) -> Result<(), String> {
    let dst = root.join("tests/upstream");
    fs::create_dir_all(&dst).map_err(|e| format!("failed to create {}: {e}", dst.display()))?;

    for file in ["pw-tests.json", "pw-expectations.json"] {
        let src = upstream_dir.join("tests").join(file);
        if src.exists() {
            fs::copy(&src, dst.join(file))
                .map_err(|e| format!("failed to copy {}: {e}", src.display()))?;
        }
    }

    let pw_patches_src = upstream_dir.join("scripts/patches/playwright");
    if pw_patches_src.exists() {
        let pw_patches_dst = dst.join("playwright-patches");
        if pw_patches_dst.exists() {
            fs::remove_dir_all(&pw_patches_dst)
                .map_err(|e| format!("failed to clear {}: {e}", pw_patches_dst.display()))?;
        }
        xfs::copy_dir_filtered(&pw_patches_src, &pw_patches_dst, &[])
            .map_err(|e| format!("failed to copy playwright patches: {e}"))?;
    }
    Ok(())
}
