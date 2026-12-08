# Snowkite

> **Same kite, different surface.**

Snowkite is a lightweight, single-binary, full-Rust browser built on the
[Kitesurf](https://github.com/cloudflare/kitesurf) core: the same kite
(core), moved from water to snow — from Workers, where Kitesurf runs, to
native, where Snowkite runs.

It is a browser for **easy end-to-end testing and specialised automation** —
not a general-purpose daily browser, and not a rival to Kitesurf.

## Initial scope: stateless core + state provider

A native port plus CDP plus a state provider is already more than enough
to start with.

- The **core stays stateless**, as Kitesurf itself is. Keeping it stateless
  also keeps the diff against upstream minimal, which is the point of the
  porting strategy.
- **State lives outside the core, in a provider.** At the start of a
  session the core receives state from the provider; at the end it hands
  state back. A Rust-native provider that works on `std` as-is (a plain
  file-backed one) ships as the default, and providers are easy to swap:
  a KV store, a live login that fetches state on the spot, and so on.
- That keeps the useful ability — starting e2e from a logged-in snapshot,
  for example — without the core owning any state. The capability is the
  same; only where the state lives changes.

## Design principles

- **Lightweight.** The core's lightness comes from the renderer. Nothing
  is held when idle; you pay only for what a run actually uses.
- **Minimal diff against upstream.** The core is not rewritten; Snowkite
  follows Kitesurf with a patch series. When in doubt, stay close to
  upstream rather than building it in on the Snowkite side.
- **Stateless core; state lives outside.** The core holds no state.
  Anything stateful goes through a provider, never into the core.

## Why Kitesurf

- A thorough test suite.
- Low memory even with JavaScript in the loop.
- It is the core of Cloudflare's Browser Run, so it is maintained by a
  strong upstream.
- Its `native-host` configuration is maintained upstream: with the feature
  on, the core's public API compiles as plain Rust instead of through
  `wasm_bindgen`.

## Architecture

- Full Rust, using the Kitesurf core natively via `native-host`.
- The core is **not rewritten**; Snowkite follows upstream with a
  diff / patch series.
- Released as a single binary.

See the [developer architecture guide (Japanese)](docs/architecture.md) for the
directory layout and the role of each crate and package.

## Goals / Non-goals

**Goals**

- Make end-to-end testing easy.
- Make specialised automation easy.

**Non-goals**

- Rivalling Kitesurf.
- Being a general-purpose daily browser.

## Status

Design phase. Feasibility research is done (native build via `native-host`
and the upstream patch approach); there is no working browser yet. The
initial scope above — stateless core plus a state provider —
was decided on 2026-11-21.

## Roadmap

- **v0** — native build, plus the subset of CDP needed to drive it from
  Playwright, plus the state provider.
- **Later** — plugin API (undecided).

## License

Apache 2.0, following upstream.
