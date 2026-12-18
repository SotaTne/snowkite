import type { decodeHtmlBytes as upstreamDecodeHtml } from "@kitesurf/dom-shim/html-encoding.ts";
// Declarative per-isolate bootstrap wiring: connects Kitesurf's `dom-shim` and
// Snowkite's Web API extensions to the private Rust `core` / `hooks` channel.

import { installDocumentWrite } from "./document-write.ts";
import { installFetch } from "./fetch.ts";
import {
  defineGlobals,
  type BootstrapContext,
  type HostCore,
  type InitialPageState,
} from "./globals.ts";
import type { InitHooks } from "./hooks.ts";
import { installIframes } from "./iframes.ts";
import { installMatchMedia } from "./match-media.ts";
import { configureTextDecoder, installTextDecoder, type TextDecoderHost } from "./text-decoder.ts";
import { installTimers } from "./timers.ts";
import { installWebStorage } from "./web-storage.ts";
import { installWindowGlobals } from "./window-globals.ts";
import { installXmlHttpRequest } from "./xhr.ts";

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

export function createInitHooks(
  buildDom: BuildDom,
  decodeHtmlBytes: typeof upstreamDecodeHtml,
): InitHooks {
  function decodeHtml(core: TextDecoderHost, bytes: Uint8Array, contentType: string) {
    configureTextDecoder(core);
    return decodeHtmlBytes(bytes, contentType);
  }

  function initializePage(core: HostCore, initialPageState: InitialPageState) {
    const global = globalThis as Record<string, unknown>;
    configureTextDecoder(core);

    // 1. Install Kitesurf's `dom-shim` globals (`document`, `window`, DOM classes).
    const bag = buildDom(core, initialPageState);
    installDomShimGlobals(global, bag);

    // 2. Compose Snowkite Web API extensions via the unified `BootstrapContext`.
    const ctx: BootstrapContext = { global, core, initialPageState };
    installTextDecoder(ctx);
    installWindowGlobals(ctx);
    installMatchMedia(ctx);
    const { fetchIframe, ...fetchHooks } = installFetch(ctx);
    installXmlHttpRequest(ctx);
    return {
      page: {
        drainCookieWrites: bag.drainCookieWrites,
        setCookieString: bag.setCookieString,
        ...installWebStorage(ctx),
        ...installDocumentWrite(ctx),
        ...installIframes(ctx, decodeHtmlBytes, fetchIframe),
      },
      tasks: { ...installTimers(ctx), ...fetchHooks },
    };
  }

  return { decodeHtml, initializePage };
}
