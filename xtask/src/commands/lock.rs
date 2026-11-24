use std::fs;
use std::path::Path;

use crate::actions::git;
use crate::cli::LockArgs;
use crate::config::{self, UpstreamLock};

pub fn run(root: &Path, args: LockArgs) -> Result<(), String> {
    let manifest = config::read_upstream(root)?;
    let src = &manifest.upstream;
    let cache_dir = root.join(&src.cache_dir);
    let upstream_dir = cache_dir.join("kitesurf");
    fs::create_dir_all(&cache_dir).map_err(|e| format!("failed to create cache dir: {e}"))?;

    let commit = git::fetch_tag(&src.repo, &src.tag, &upstream_dir)?;
    let resolved = UpstreamLock {
        version: 1,
        repo: src.repo.clone(),
        tag: src.tag.clone(),
        commit,
    };

    if args.check {
        let existing =
            config::read_lock(root)?.ok_or("upstream.lock is missing; run `cargo xtask lock`")?;
        if existing != resolved {
            return Err(format!(
                "upstream.lock is out of date (locked {} @ {}, resolved {} @ {}); run `cargo xtask lock`",
                existing.tag, existing.commit, resolved.tag, resolved.commit
            ));
        }
        println!(
            "upstream.lock is up to date ({} @ {})",
            resolved.tag,
            &resolved.commit[..12]
        );
        return Ok(());
    }

    config::write_lock(root, &resolved)?;
    println!(
        "Locked {} @ {} -> upstream.lock",
        resolved.tag,
        &resolved.commit[..12]
    );
    Ok(())
}
