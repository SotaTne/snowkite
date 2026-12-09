// Declarative per-isolate bootstrap wiring: connects Kitesurf's `dom-shim` and
// Snowkite's Web API extensions to the private Rust `core` / `hooks` channel.

import { installDocumentWrite } from "./document-write.ts";
import { installFetch, type RejectFetchHook, type ResolveFetchHook } from "./fetch.ts";
import {
  defineGlobals,
  type BootstrapContext,
  type HostCore,
  type InitialPageState,
} from "./globals.ts";
import { installMatchMedia } from "./match-media.ts";
import { installTextDecoder, setTextDecoderFactory } from "./text-decoder.ts";
import { installTimers, type InvokeTimerHook } from "./timers.ts";
import { installWebStorage, type StorageOpTuple } from "./web-storage.ts";
import { installWindowGlobals } from "./window-globals.ts";
import { installXmlHttpRequest } from "./xhr.ts";

const DECODE_HTML_HOOK = "__snowkiteDecodeHtml";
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

export interface DomShimBag {
  drainCookieWrites: () => string[];
  setCookieString: (s: string) => void;
  [key: string]: unknown;
}

type BuildDom = (core: HostCore, initialPageState: InitialPageState) => DomShimBag;

export interface SnowkiteRuntimeHooks {
  drainCookieWrites: () => string[];
  setCookieString: (s: string) => void;
  drainStorageOps: () => StorageOpTuple[];
  drainLifecycleEvents: () => string[];
  invokeTimer: InvokeTimerHook;
  resolveFetch: ResolveFetchHook;
  rejectFetch: RejectFetchHook;
}

function installDomShimGlobals(global: Record<string, unknown>, bag: DomShimBag): void {
  const publicEntries: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(bag)) {
    if (!INTERNAL_BAG_KEYS.has(key) && !key.startsWith("__ks_")) {
      publicEntries[key] = value;
    }
  }
  defineGlobals(global, publicEntries, {
    enumerable: (key) => key === "document" || key === "window" || key === "self",
    mirrorWindow: false,
  });
}

export function registerBootstrapHook(
  buildDom: BuildDom,
  decodeHtmlBytes: (bytes: Uint8Array, contentType: string) => { html: string; charset: string },
): void {
  Object.defineProperty(globalThis, DECODE_HTML_HOOK, {
    value: (
      createTextDecoder: HostCore["createTextDecoder"],
      bytes: Uint8Array,
      contentType: string,
    ) => {
      setTextDecoderFactory(createTextDecoder);
      return decodeHtmlBytes(bytes, contentType);
    },
    configurable: true,
  });

  function bootstrapDom(core: HostCore, initialPageState: InitialPageState): SnowkiteRuntimeHooks {
    const global = globalThis as Record<string, unknown>;
    // One-shot hook: remove from `globalThis` immediately on entry.
    // The currently running `bootstrapDom` invocation continues uninterrupted,
    // while ensuring DOM initialization, error paths, and page scripts never observe it.
    delete global[BOOTSTRAP_HOOK];
    delete global[DECODE_HTML_HOOK];
    setTextDecoderFactory(core.createTextDecoder);

    // 1. Install Kitesurf's `dom-shim` globals (`document`, `window`, DOM classes).
    const bag = buildDom(core, initialPageState);
    installDomShimGlobals(global, bag);

    // 2. Compose Snowkite Web API extensions via the unified `BootstrapContext`.
    const ctx: BootstrapContext = { global, core, initialPageState };
    installTextDecoder(ctx);
    installWindowGlobals(ctx);
    installMatchMedia(ctx);
    const fetchHooks = installFetch(ctx);
    installXmlHttpRequest(ctx);
    return {
      drainCookieWrites: bag.drainCookieWrites,
      setCookieString: bag.setCookieString,
      ...installWebStorage(ctx),
      ...installDocumentWrite(ctx),
      ...installTimers(ctx),
      ...fetchHooks,
    };
  }

  Object.defineProperty(globalThis, BOOTSTRAP_HOOK, {
    value: bootstrapDom,
    configurable: true,
    writable: true,
    enumerable: false,
  });
}
