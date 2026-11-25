import "./web-globals.ts";
import { buildDocument } from "../../../vendor/dom-shim/src/index.ts";

const INTERNAL_BAG_KEYS = new Set([
  "setReadyState",
  "drainCookieWrites",
  "setCookieString",
  "nodeFor",
  "notifyImageResults",
  "notifyStylesheetResults",
  "getActiveElement",
  "drainCdpMutations",
  "applyDeclarativeShadowRoots",
]);

function bootstrapDom(
  core: Parameters<typeof buildDocument>[0],
  opts: Parameters<typeof buildDocument>[1],
): ReturnType<typeof buildDocument> {
  const bag = buildDocument(core, opts);
  const g = globalThis as Record<string, unknown>;
  for (const [key, value] of Object.entries(bag)) {
    if (INTERNAL_BAG_KEYS.has(key) || key.startsWith("__ks_")) {
      continue;
    }
    try {
      Object.defineProperty(g, key, {
        value,
        configurable: true,
        writable: true,
        enumerable: key === "document" || key === "window" || key === "self",
      });
    } catch {
      // Skip non-configurable built-in globals.
    }
  }
  return bag;
}

// Expose a one-shot bootstrap hook on globalThis for Snowkite's V8 runtime.
// The runtime calls this with the native DomHandle bridge and deletes the hook
// immediately so page scripts never see it.
Object.defineProperty(globalThis, "__snowkiteBootstrapDom", {
  value: bootstrapDom,
  configurable: true,
  writable: true,
  enumerable: false,
});
