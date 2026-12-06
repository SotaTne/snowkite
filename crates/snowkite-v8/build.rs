//! Build-time V8 Startup Snapshot generator for Kitesurf's `dom-shim` bundle.
//!
//! Mirrors Chromium's `mksnapshot` / Deno's `build.rs` architecture: V8's
//! `SnapshotCreator` runs in this separate build-script OS process so runtime
//! processes only ever deserialize a single immutable `&'static [u8]` snapshot.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let bundle_path = manifest_dir.join("../../js/dom-shim-bundle/dist/dom-shim.bundle.js");
    println!("cargo:rerun-if-changed={}", bundle_path.display());

    let bundle_js = fs::read_to_string(&bundle_path).unwrap_or_else(|err| {
        panic!(
            "missing dom-shim bundle at {} ({err}); run `pnpm --dir js/dom-shim-bundle run build` first",
            bundle_path.display()
        )
    });

    let snapshot = build_snapshot(&bundle_js);

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let out_path = out_dir.join("dom_shim.snapshot.bin");
    fs::write(&out_path, snapshot).unwrap_or_else(|err| {
        panic!(
            "failed to write V8 snapshot to {}: {err}",
            out_path.display()
        )
    });
}

fn build_snapshot(bootstrap_js: &str) -> Vec<u8> {
    let platform = v8::new_default_platform(0, false).make_shared();
    v8::V8::initialize_platform(platform);
    v8::V8::initialize();

    let mut isolate = v8::Isolate::snapshot_creator(None, None);
    {
        v8::scope!(let handle_scope, &mut isolate);
        let context = v8::Context::new(handle_scope, Default::default());
        {
            let scope = &mut v8::ContextScope::new(handle_scope, context);
            v8::tc_scope!(let try_catch, scope);

            let code = v8::String::new(try_catch, bootstrap_js)
                .expect("failed to allocate V8 snapshot source string");

            if v8::Script::compile(try_catch, code, None)
                .and_then(|script| script.run(try_catch))
                .is_none()
            {
                let msg = try_catch
                    .exception()
                    .and_then(|exc| exc.to_string(try_catch))
                    .map(|s| s.to_rust_string_lossy(try_catch))
                    .unwrap_or_else(|| "unknown V8 snapshot exception".to_string());
                panic!("failed to evaluate dom-shim bundle while creating V8 snapshot: {msg}");
            }

            try_catch.perform_microtask_checkpoint();
        }
        handle_scope.set_default_context(context);
    }

    isolate
        .create_blob(v8::FunctionCodeHandling::Keep)
        .expect("V8 failed to serialize dom-shim startup snapshot blob")
        .to_vec()
}
