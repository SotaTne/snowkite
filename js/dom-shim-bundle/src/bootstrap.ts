import { installTimers, type HostTimerCore, type InvokeTimerHook } from "./timers.ts";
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

export interface BootstrapOpts {
  pageUrl: string;
  initialCookieString?: string;
  initialLocalStorage?: ReadonlyArray<readonly [string, string]>;
  initialSessionStorage?: ReadonlyArray<readonly [string, string]>;
}

export interface DomShimBag {
  drainCookieWrites: () => string[];
  setCookieString: (s: string) => void;
  [key: string]: unknown;
}

export type BuildDocumentFn = (core: never, opts: BootstrapOpts) => DomShimBag;

export interface SnowkiteRuntimeHooks {
  drainCookieWrites: () => string[];
  setCookieString: (s: string) => void;
  drainStorageOps: () => StorageOpTuple[];
  invokeTimer: InvokeTimerHook;
}

export function registerBootstrapHook(buildDocument: BuildDocumentFn): void {
  function bootstrapDom(core: never, opts: BootstrapOpts): SnowkiteRuntimeHooks {
    const g = globalThis as Record<string, unknown>;
    // One-shot hook: remove from `globalThis` immediately on entry.
    // The currently running `bootstrapDom` invocation continues uninterrupted,
    // while ensuring `buildDocument`, error paths, and page scripts never observe it.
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
    const invokeTimer = installTimers(g, core as unknown as HostTimerCore);

    return {
      drainCookieWrites: bag.drainCookieWrites,
      setCookieString: bag.setCookieString,
      drainStorageOps,
      invokeTimer,
    };
  }

  Object.defineProperty(globalThis, BOOTSTRAP_HOOK, {
    value: bootstrapDom,
    configurable: true,
    writable: true,
    enumerable: false,
  });
}
