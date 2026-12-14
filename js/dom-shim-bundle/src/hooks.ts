import type { RejectFetchHook, ResolveFetchHook } from "./fetch.ts";
import type { HostCore, InitialPageState } from "./globals.ts";
import type { TextDecoderHost } from "./text-decoder.ts";
import type { InvokeTimerHook } from "./timers.ts";
import type { StorageOpTuple } from "./web-storage.ts";

export interface InitHooks {
  decodeHtml: (
    core: TextDecoderHost,
    bytes: Uint8Array,
    contentType: string,
  ) => { html: string; charset: string };
  initializePage: (core: HostCore, initialPageState: InitialPageState) => { page: PageHooks; tasks: TaskHooks };
}

export interface PageHooks {
  drainCookieWrites: () => string[];
  setCookieString: (s: string) => void;
  drainStorageOps: () => StorageOpTuple[];
  drainLifecycleEvents: () => string[];
  staticIframeUrls: () => string[];
  installIframeContent: (index: number, url: string, contentType: string, bytes: Uint8Array) => void;
}

export interface TaskHooks {
  invokeTimer: InvokeTimerHook;
  resolveFetch: ResolveFetchHook;
  rejectFetch: RejectFetchHook;
}

export function registerInitHooks(hooks: InitHooks): void {
  Object.defineProperty(globalThis, "__snowkiteInitHooks", {
    value: hooks,
    configurable: true,
  });
}
