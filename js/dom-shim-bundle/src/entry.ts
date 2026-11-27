import "./web-globals.ts";
import { buildDocument } from "../../../vendor/dom-shim/src/index.ts";
import { installWebStorage, type StorageOpTuple } from "./web-storage.ts";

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

type BootstrapOpts = Parameters<typeof buildDocument>[1] & {
  initialLocalStorage?: ReadonlyArray<readonly [string, string]>;
  initialSessionStorage?: ReadonlyArray<readonly [string, string]>;
};

export interface SnowkiteRuntimeHooks {
  drainCookieWrites: () => string[];
  setCookieString: (s: string) => void;
  drainStorageOps: () => StorageOpTuple[];
}

function bootstrapDom(
  core: Parameters<typeof buildDocument>[0],
  opts: BootstrapOpts,
): SnowkiteRuntimeHooks {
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

  const drainStorageOps = installWebStorage(
    g,
    opts.initialLocalStorage,
    opts.initialSessionStorage,
  );

  return {
    drainCookieWrites: bag.drainCookieWrites,
    setCookieString: bag.setCookieString,
    drainStorageOps,
  };
}

Object.defineProperty(globalThis, BOOTSTRAP_HOOK, {
  value: bootstrapDom,
  configurable: true,
  writable: true,
  enumerable: false,
});
