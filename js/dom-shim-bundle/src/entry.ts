import "./web-globals.ts";
import { buildDocument } from "../../../vendor/dom-shim/src/index.ts";

const BOOTSTRAP_HOOK = "__snowkiteBootstrapDom";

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
  const g = globalThis as Record<string, unknown>;
  // One-shot hook: remove immediately so page scripts never observe it.
  delete g[BOOTSTRAP_HOOK];

  const bag = buildDocument(core, opts);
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

Object.defineProperty(globalThis, BOOTSTRAP_HOOK, {
  value: bootstrapDom,
  configurable: true,
  writable: true,
  enumerable: false,
});
