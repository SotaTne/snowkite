use std::fs;
use std::path::{Path, PathBuf};

use crate::actions::{crates_io, fs as xfs, git};
use crate::cli::SyncArgs;
use crate::config::{self, CopyEntry, CopySource, UpstreamLock, UpstreamManifest};

pub fn run(root: &Path, args: SyncArgs) -> Result<(), String> {
    let manifest = config::read_upstream(root)?;
    let cache_dir = root.join(&manifest.upstream.cache_dir);
    let upstream_dir = cache_dir.join("kitesurf");
    let crate_cache_dir = cache_dir.join("crates");
    fs::create_dir_all(&crate_cache_dir).map_err(|e| format!("failed to create cache dir: {e}"))?;

    let lock = resolve_lock(root, &manifest, &args, &upstream_dir)?;

    if !args.only.is_empty() {
        for name in &args.only {
            let is_copy = manifest.vendor.copy.contains_key(name);
            let is_crates = manifest.vendor.patched_crates_io.contains_key(name);
            if !is_copy && !is_crates {
                return Err(format!("unknown target `{name}` in upstream.toml"));
            }
        }
    }

    let should_run = |name: &str| args.only.is_empty() || args.only.iter().any(|n| n == name);
    let mut synced = 0;

    for (name, entry) in &manifest.vendor.copy {
        if !should_run(name) {
            continue;
        }
        let dest = manifest.vendor.resolve_copy_dest(name, entry);
        let patches_dir = manifest.vendor.resolve_patches_dir(name);
        println!("==> [{name}] -> {}", dest.display());
        sync_copy(root, &upstream_dir, name, entry, &dest, &patches_dir)?;
        synced += 1;
    }

    for (name, patched) in &manifest.vendor.patched_crates_io {
        if !should_run(name) {
            continue;
        }
        let dest = manifest.vendor.resolve_crates_dest(name, patched);
        println!("==> [{name}] -> {}", dest.display());
        sync_crates_io_patches(root, &upstream_dir, &crate_cache_dir, &patched.from, &dest)?;
        synced += 1;
    }

    println!(
        "Synced {synced} target(s) from {} @ {}.",
        lock.tag,
        &lock.commit[..12]
    );
    Ok(())
}

fn resolve_lock(
    root: &Path,
    manifest: &UpstreamManifest,
    args: &SyncArgs,
    upstream_dir: &Path,
) -> Result<UpstreamLock, String> {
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

    let src = &manifest.upstream;
    let commit = git::fetch_tag(&src.repo, &src.tag, upstream_dir)?;
    let resolved = UpstreamLock {
        version: 1,
        repo: src.repo.clone(),
        tag: src.tag.clone(),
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

fn sync_copy(
    root: &Path,
    upstream_dir: &Path,
    name: &str,
    entry: &CopyEntry,
    dest: &Path,
    patches_dir: &Path,
) -> Result<(), String> {
    match &entry.from {
        CopySource::Dir(src) => sync_dir(root, upstream_dir, src, dest, &entry.exclude)?,
        CopySource::Files(files) => sync_files(root, upstream_dir, files, dest)?,
    }

    let patches = xfs::list_patches(&root.join(patches_dir))?;
    if !patches.is_empty() {
        if !entry.allow_patches {
            return Err(format!(
                "found {} patch(es) in {} for `{name}`, but `allow_patches` is false in upstream.toml",
                patches.len(),
                patches_dir.display()
            ));
        }
        let dst_abs = root.join(dest);
        git::init_base(&dst_abs, "upstream-base")?;
        println!(
            "    Applying {} patch(es) from {}...",
            patches.len(),
            patches_dir.display()
        );
        git::apply_patches(&dst_abs, &patches)?;
    }
    Ok(())
}

fn sync_dir(
    root: &Path,
    upstream_dir: &Path,
    src: &Path,
    dest: &Path,
    exclude: &[String],
) -> Result<(), String> {
    let src_abs = upstream_dir.join(src);
    let dst_abs = root.join(dest);
    if dst_abs.exists() {
        fs::remove_dir_all(&dst_abs)
            .map_err(|e| format!("failed to clear {}: {e}", dst_abs.display()))?;
    }
    let skip: Vec<&str> = exclude.iter().map(String::as_str).collect();
    xfs::copy_dir_filtered(&src_abs, &dst_abs, &skip)
        .map_err(|e| format!("failed to copy {}: {e}", src_abs.display()))
}

fn sync_files(
    root: &Path,
    upstream_dir: &Path,
    files: &[PathBuf],
    dest: &Path,
) -> Result<(), String> {
    let dst_abs = root.join(dest);
    fs::create_dir_all(&dst_abs)
        .map_err(|e| format!("failed to create {}: {e}", dst_abs.display()))?;
    for rel in files {
        let src_abs = upstream_dir.join(rel);
        let file_name = rel
            .file_name()
            .ok_or_else(|| format!("invalid file path: {}", rel.display()))?;
        if !src_abs.exists() {
            return Err(format!("upstream file not found: {}", rel.display()));
        }
        fs::copy(&src_abs, dst_abs.join(file_name))
            .map_err(|e| format!("failed to copy {}: {e}", src_abs.display()))?;
    }
    Ok(())
}

fn sync_crates_io_patches(
    root: &Path,
    upstream_dir: &Path,
    crate_cache_dir: &Path,
    src: &Path,
    dest: &Path,
) -> Result<(), String> {
    let patches_root = upstream_dir.join(src);
    let vendor_crates = root.join(dest);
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
            .ok_or("invalid directory name in patches dir")?;

        let Some((crate_name, version)) = crates_io::split_crate_dir(dir_name) else {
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

    println!("    Materialised {count} crate(s).");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_workspace(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "snowkite-xtask-sync-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sync_copy_copies_dir_respecting_exclude() {
        let root = temp_workspace("dir-exclude");
        let upstream = root.join("upstream");
        fs::create_dir_all(upstream.join("pkg/src")).unwrap();
        fs::create_dir_all(upstream.join("pkg/node_modules")).unwrap();
        fs::write(upstream.join("pkg/src/index.ts"), "export const x = 1;\n").unwrap();
        fs::write(upstream.join("pkg/node_modules/skip.js"), "ignored\n").unwrap();

        let entry = CopyEntry {
            from: CopySource::Dir(PathBuf::from("pkg")),
            to: None,
            exclude: vec!["node_modules".into()],
            allow_patches: false,
        };

        sync_copy(
            &root,
            &upstream,
            "dom-shim",
            &entry,
            Path::new("vendor/dom-shim"),
            Path::new("patches/dom-shim"),
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(root.join("vendor/dom-shim/src/index.ts")).unwrap(),
            "export const x = 1;\n"
        );
        assert!(!root.join("vendor/dom-shim/node_modules").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_copy_copies_files_and_errors_on_missing() {
        let root = temp_workspace("files");
        let upstream = root.join("upstream");
        fs::create_dir_all(upstream.join("tests")).unwrap();
        fs::write(upstream.join("tests/a.json"), "{}\n").unwrap();

        let ok_entry = CopyEntry {
            from: CopySource::Files(vec![PathBuf::from("tests/a.json")]),
            to: None,
            exclude: vec![],
            allow_patches: false,
        };
        sync_copy(
            &root,
            &upstream,
            "tests",
            &ok_entry,
            Path::new("vendor/tests"),
            Path::new("patches/tests"),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("vendor/tests/a.json")).unwrap(),
            "{}\n"
        );

        let missing_entry = CopyEntry {
            from: CopySource::Files(vec![PathBuf::from("tests/missing.json")]),
            to: None,
            exclude: vec![],
            allow_patches: false,
        };
        let err = sync_copy(
            &root,
            &upstream,
            "tests",
            &missing_entry,
            Path::new("vendor/tests"),
            Path::new("patches/tests"),
        )
        .unwrap_err();
        assert!(err.contains("upstream file not found"), "got: {err}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_copy_rejects_patches_when_allow_patches_is_false() {
        let root = temp_workspace("reject-patch");
        let upstream = root.join("upstream");
        fs::create_dir_all(upstream.join("pkg")).unwrap();
        fs::write(upstream.join("pkg/a.txt"), "hello\n").unwrap();
        fs::create_dir_all(root.join("patches/dom-shim")).unwrap();
        fs::write(
            root.join("patches/dom-shim/0001-forbidden.patch"),
            "diff --git a/a.txt b/a.txt\n",
        )
        .unwrap();

        let entry = CopyEntry {
            from: CopySource::Dir(PathBuf::from("pkg")),
            to: None,
            exclude: vec![],
            allow_patches: false,
        };
        let err = sync_copy(
            &root,
            &upstream,
            "dom-shim",
            &entry,
            Path::new("vendor/dom-shim"),
            Path::new("patches/dom-shim"),
        )
        .unwrap_err();
        assert!(
            err.contains("allow_patches") && err.contains("dom-shim"),
            "unexpected error: {err}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_copy_applies_patches_when_allow_patches_is_true() {
        let root = temp_workspace("apply-patch");
        let upstream = root.join("upstream");
        fs::create_dir_all(upstream.join("pkg")).unwrap();
        fs::write(upstream.join("pkg/hello.txt"), "hello\n").unwrap();

        fs::create_dir_all(root.join("patches/core")).unwrap();
        fs::write(
            root.join("patches/core/0001-update-hello.patch"),
            "\
From 0000000000000000000000000000000000000000 Mon Sep 17 00:00:00 2001
From: Snowkite Test <test@snowkite.local>
Date: Tue, 24 Nov 2026 00:00:00 +0000
Subject: [PATCH] update hello

---
 hello.txt | 2 +-
 1 file changed, 1 insertion(+), 1 deletion(-)

diff --git a/hello.txt b/hello.txt
--- a/hello.txt
+++ b/hello.txt
@@ -1 +1 @@
-hello
+hello snowkite
",
        )
        .unwrap();

        let entry = CopyEntry {
            from: CopySource::Dir(PathBuf::from("pkg")),
            to: None,
            exclude: vec![],
            allow_patches: true,
        };
        sync_copy(
            &root,
            &upstream,
            "core",
            &entry,
            Path::new("vendor/core"),
            Path::new("patches/core"),
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(root.join("vendor/core/hello.txt")).unwrap(),
            "hello snowkite\n"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
