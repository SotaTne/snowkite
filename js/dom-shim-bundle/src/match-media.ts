// Thin `window.matchMedia` / `MediaQueryList` wrapper backed by Rust's `stylo`
// media query parser and evaluator (`core.matchMedia(query)`).

import { defineGlobals, type BootstrapContext, type HostCore } from "./globals.ts";

type MediaListener = ((event: unknown) => void) | { handleEvent: (event: unknown) => void };

function invokeListener(listener: MediaListener, target: unknown, event: unknown): void {
  if (typeof listener === "function") {
    listener.call(target, event);
  } else if (listener && typeof listener.handleEvent === "function") {
    listener.handleEvent(event);
  }
}

class MediaQueryListImpl {
  readonly #media: string;
  readonly #core: HostCore;
  readonly #listeners = new Map<string, Set<MediaListener>>();
  onchange: ((event: unknown) => void) | null = null;

  constructor(media: string, core: HostCore) {
    this.#media = media;
    this.#core = core;
  }

  get media(): string {
    return this.#media;
  }

  get matches(): boolean {
    return Boolean(this.#core.matchMedia?.(this.#media));
  }

  addEventListener(type: string, listener: MediaListener | null): void {
    if (!listener) return;
    const key = String(type);
    let set = this.#listeners.get(key);
    if (!set) {
      set = new Set();
      this.#listeners.set(key, set);
    }
    set.add(listener);
  }

  removeEventListener(type: string, listener: MediaListener | null): void {
    if (!listener) return;
    this.#listeners.get(String(type))?.delete(listener);
  }

  addListener(listener: MediaListener | null): void {
    this.addEventListener("change", listener);
  }

  removeListener(listener: MediaListener | null): void {
    this.removeEventListener("change", listener);
  }

  dispatchEvent(event: { type?: string }): boolean {
    const type = String(event?.type ?? "");
    if (type === "change" && typeof this.onchange === "function") {
      this.onchange.call(this, event);
    }
    const set = this.#listeners.get(type);
    if (set) {
      for (const listener of Array.from(set)) {
        invokeListener(listener, this, event);
      }
    }
    return true;
  }
}

Object.defineProperty(MediaQueryListImpl, "name", {
  value: "MediaQueryList",
  configurable: true,
});

export function installMatchMedia(ctx: BootstrapContext): void {
  const { global, core } = ctx;
  function matchMedia(query: string): MediaQueryListImpl {
    return new MediaQueryListImpl(String(query), core);
  }
  defineGlobals(
    global,
    {
      matchMedia,
      MediaQueryList: MediaQueryListImpl,
    },
    { enumerable: false },
  );
}
