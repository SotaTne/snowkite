// Thin `XMLHttpRequest` Web API layered on top of Snowkite's `fetch` pipeline.
// All HTTP transport, redirects, and cookie state stay in Rust (`snowkite-runtime`).

import { defineGlobals, type BootstrapContext } from "./globals.ts";

type XhrListener = ((event: unknown) => void) | { handleEvent: (event: unknown) => void };
type XhrResponseType = "" | "text" | "json" | "arraybuffer" | "blob" | "document";

interface FetchHeadersLike {
  entries?: () => IterableIterator<[string, string]>;
  forEach?: (cb: (value: string, key: string) => void) => void;
}

interface FetchResponseLike {
  status: number;
  statusText: string;
  url: string;
  headers?: FetchHeadersLike;
  arrayBuffer: () => Promise<ArrayBuffer>;
}

type FetchFn = (
  input: string,
  init?: {
    method?: string;
    headers?: ReadonlyArray<readonly [string, string]>;
    body?: unknown;
  },
) => Promise<FetchResponseLike>;

function invokeListener(listener: XhrListener, target: unknown, event: unknown): void {
  if (typeof listener === "function") {
    listener.call(target, event);
  } else if (listener && typeof listener.handleEvent === "function") {
    listener.handleEvent(event);
  }
}

function createEvent(global: Record<string, unknown>, type: string, target: unknown): unknown {
  const EventCtor = global.Event as (new (type: string) => Record<string, unknown>) | undefined;
  const ev: Record<string, unknown> =
    typeof EventCtor === "function" ? new EventCtor(type) : { type };
  try {
    Object.defineProperty(ev, "target", { value: target, configurable: true });
    Object.defineProperty(ev, "currentTarget", { value: target, configurable: true });
  } catch {
    // Ignore if Event already defines non-configurable target properties.
  }
  return ev;
}

function createInvalidStateError(global: Record<string, unknown>, msg: string): Error {
  const DomExceptionCtor = global.DOMException as
    | (new (message?: string, name?: string) => Error)
    | undefined;
  if (typeof DomExceptionCtor === "function") {
    return new DomExceptionCtor(msg, "InvalidStateError");
  }
  const err = new Error(msg);
  err.name = "InvalidStateError";
  return err;
}

class XhrEventTarget {
  readonly #listeners = new Map<string, Set<XhrListener>>();
  readonly _global: Record<string, unknown>;

  onloadstart: ((event: unknown) => void) | null = null;
  onprogress: ((event: unknown) => void) | null = null;
  onabort: ((event: unknown) => void) | null = null;
  onerror: ((event: unknown) => void) | null = null;
  onload: ((event: unknown) => void) | null = null;
  ontimeout: ((event: unknown) => void) | null = null;
  onloadend: ((event: unknown) => void) | null = null;

  constructor(global: Record<string, unknown>) {
    this._global = global;
  }

  addEventListener(type: string, listener: XhrListener | null): void {
    if (!listener) return;
    const key = String(type);
    let set = this.#listeners.get(key);
    if (!set) {
      set = new Set();
      this.#listeners.set(key, set);
    }
    set.add(listener);
  }

  removeEventListener(type: string, listener: XhrListener | null): void {
    if (!listener) return;
    this.#listeners.get(String(type))?.delete(listener);
  }

  dispatchEvent(event: { type?: string }): boolean {
    const type = String(event?.type ?? "");
    const handler = (this as unknown as Record<string, unknown>)[`on${type}`];
    if (typeof handler === "function") {
      handler.call(this, event);
    }
    const set = this.#listeners.get(type);
    if (set) {
      for (const listener of Array.from(set)) {
        invokeListener(listener, this, event);
      }
    }
    return true;
  }

  _fire(type: string): void {
    this.dispatchEvent(createEvent(this._global, type, this) as { type?: string });
  }
}

function collectResponseHeaders(headers?: FetchHeadersLike): Array<[string, string]> {
  const out: Array<[string, string]> = [];
  if (!headers) return out;
  if (typeof headers.entries === "function") {
    for (const [k, v] of headers.entries()) {
      out.push([String(k).toLowerCase(), String(v)]);
    }
  } else if (typeof headers.forEach === "function") {
    headers.forEach((v, k) => {
      out.push([String(k).toLowerCase(), String(v)]);
    });
  }
  return out;
}

export function installXmlHttpRequest(ctx: BootstrapContext): void {
  const { global } = ctx;

  class XMLHttpRequestImpl extends XhrEventTarget {
    static readonly UNSENT = 0;
    static readonly OPENED = 1;
    static readonly HEADERS_RECEIVED = 2;
    static readonly LOADING = 3;
    static readonly DONE = 4;

    readonly UNSENT = 0;
    readonly OPENED = 1;
    readonly HEADERS_RECEIVED = 2;
    readonly LOADING = 3;
    readonly DONE = 4;

    onreadystatechange: ((event: unknown) => void) | null = null;
    timeout = 0;
    withCredentials = false;
    readonly upload: XhrEventTarget;

    #readyState = 0;
    #method = "GET";
    #url = "";
    #requestHeaders = new Map<string, string>();
    #responseHeaders: Array<[string, string]> = [];
    #responseType: XhrResponseType = "";
    #status = 0;
    #statusText = "";
    #responseURL = "";
    #responseBytes: Uint8Array | null = null;
    #responseTextCache: string | null = null;
    #inFlight = false;
    #requestSeq = 0;

    constructor() {
      super(global);
      this.upload = new XhrEventTarget(global);
    }

    get readyState(): number {
      return this.#readyState;
    }

    get status(): number {
      return this.#status;
    }

    get statusText(): string {
      return this.#statusText;
    }

    get responseURL(): string {
      return this.#responseURL;
    }

    get responseType(): XhrResponseType {
      return this.#responseType;
    }

    set responseType(value: XhrResponseType) {
      if (this.#readyState === 3 || this.#readyState === 4) {
        throw createInvalidStateError(
          global,
          "Failed to set 'responseType' on 'XMLHttpRequest': The response type cannot be set if the object's state is LOADING or DONE.",
        );
      }
      const next = String(value) as XhrResponseType;
      if (
        next === "" ||
        next === "text" ||
        next === "json" ||
        next === "arraybuffer" ||
        next === "blob" ||
        next === "document"
      ) {
        this.#responseType = next;
      }
    }

    get responseText(): string {
      if (this.#responseType !== "" && this.#responseType !== "text") {
        throw createInvalidStateError(
          global,
          `Failed to read 'responseText' from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was '${this.#responseType}').`,
        );
      }
      return this.#decodeText();
    }

    get response(): unknown {
      if (this.#responseType === "" || this.#responseType === "text") {
        return this.#decodeText();
      }
      if (this.#readyState !== 4 || !this.#responseBytes) {
        return null;
      }
      if (this.#responseType === "arraybuffer") {
        return this.#responseBytes.buffer.slice(
          this.#responseBytes.byteOffset,
          this.#responseBytes.byteOffset + this.#responseBytes.byteLength,
        );
      }
      if (this.#responseType === "json") {
        try {
          return JSON.parse(this.#decodeText());
        } catch {
          return null;
        }
      }
      return this.#decodeText();
    }

    get responseXML(): null {
      return null;
    }

    open(method: string, url: string, _async = true, _user?: string | null, _password?: string | null): void {
      this.#requestSeq += 1;
      this.#inFlight = false;
      this.#method = String(method).toUpperCase();
      this.#url = String(url);
      this.#requestHeaders.clear();
      this.#responseHeaders = [];
      this.#status = 0;
      this.#statusText = "";
      this.#responseURL = "";
      this.#responseBytes = null;
      this.#responseTextCache = null;
      this.#setReadyState(1);
    }

    setRequestHeader(name: string, value: string): void {
      if (this.#readyState !== 1 || this.#inFlight) {
        throw createInvalidStateError(
          global,
          "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.",
        );
      }
      const key = String(name);
      const val = String(value);
      const existing = this.#requestHeaders.get(key);
      this.#requestHeaders.set(key, existing !== undefined ? `${existing}, ${val}` : val);
    }

    overrideMimeType(_mime: string): void {}

    getResponseHeader(name: string): string | null {
      if (this.#readyState < 2) return null;
      const target = String(name).toLowerCase();
      const matched: string[] = [];
      for (const [k, v] of this.#responseHeaders) {
        if (k === target) matched.push(v);
      }
      return matched.length > 0 ? matched.join(", ") : null;
    }

    getAllResponseHeaders(): string {
      if (this.#readyState < 2 || this.#responseHeaders.length === 0) return "";
      const grouped = new Map<string, string[]>();
      for (const [k, v] of this.#responseHeaders) {
        const list = grouped.get(k);
        if (list) {
          list.push(v);
        } else {
          grouped.set(k, [v]);
        }
      }
      return (
        Array.from(grouped.keys())
          .sort()
          .map((k) => `${k}: ${grouped.get(k)!.join(", ")}`)
          .join("\r\n") + "\r\n"
      );
    }

    send(body: unknown = null): void {
      if (this.#readyState !== 1 || this.#inFlight) {
        throw createInvalidStateError(
          global,
          "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.",
        );
      }
      const fetchFn = global.fetch as FetchFn | undefined;
      if (typeof fetchFn !== "function") {
        throw new Error("XMLHttpRequest requires global fetch");
      }

      const seq = this.#requestSeq;
      this.#inFlight = true;
      this._fire("loadstart");

      const headers = Array.from(this.#requestHeaders.entries());
      const init: {
        method: string;
        headers: ReadonlyArray<readonly [string, string]>;
        body?: unknown;
      } = {
        method: this.#method,
        headers,
      };
      if (body !== null && body !== undefined && this.#method !== "GET" && this.#method !== "HEAD") {
        init.body = body;
      }

      fetchFn(this.#url, init)
        .then(async (res) => {
          if (seq !== this.#requestSeq) return;
          this.#status = res.status;
          this.#statusText = res.statusText;
          this.#responseURL = res.url;
          this.#responseHeaders = collectResponseHeaders(res.headers);
          this.#setReadyState(2);

          const buf = await res.arrayBuffer();
          if (seq !== this.#requestSeq) return;
          this.#responseBytes = new Uint8Array(buf);
          this.#responseTextCache = null;
          this.#setReadyState(3);
          this._fire("progress");

          this.#inFlight = false;
          this.#setReadyState(4);
          this._fire("load");
          this._fire("loadend");
        })
        .catch(() => {
          if (seq !== this.#requestSeq) return;
          this.#inFlight = false;
          this.#status = 0;
          this.#statusText = "";
          this.#responseHeaders = [];
          this.#responseBytes = null;
          this.#responseTextCache = null;
          this.#setReadyState(4);
          this._fire("error");
          this._fire("loadend");
        });
    }

    abort(): void {
      const wasInFlight = this.#inFlight;
      this.#requestSeq += 1;
      this.#inFlight = false;
      this.#status = 0;
      this.#statusText = "";
      this.#responseHeaders = [];
      this.#responseBytes = null;
      this.#responseTextCache = null;
      if (wasInFlight) {
        this.#setReadyState(4);
        this._fire("abort");
        this._fire("loadend");
      }
      this.#readyState = 0;
    }

    #setReadyState(next: number): void {
      if (this.#readyState === next) return;
      this.#readyState = next;
      this._fire("readystatechange");
    }

    #decodeText(): string {
      if (this.#readyState < 3 || !this.#responseBytes) return "";
      if (this.#responseTextCache === null) {
        this.#responseTextCache = new TextDecoder().decode(this.#responseBytes);
      }
      return this.#responseTextCache;
    }
  }

  Object.defineProperty(XMLHttpRequestImpl, "name", {
    value: "XMLHttpRequest",
    configurable: true,
  });

  defineGlobals(global, { XMLHttpRequest: XMLHttpRequestImpl }, { enumerable: false });
}
