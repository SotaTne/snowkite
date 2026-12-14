// Ultra-thin JS Fetch API (`Headers`, `Response`, `fetch`) backed by Rust's `FetchQueue`.
// JS only holds `id -> { resolve, reject }` and standard Headers/Response wrappers;
// all network I/O, redirects, and cookie state live in Rust.

import type { IframePost } from "@kitesurf/dom-shim/internal-state.ts";
import { defineGlobals, type BootstrapContext } from "./globals.ts";

export type ResolveFetchHook = (
  id: number,
  status: number,
  statusText: string,
  url: string,
  headers: ReadonlyArray<readonly [string, string]>,
  body: Uint8Array,
) => void;

export type RejectFetchHook = (id: number, message: string) => void;

type HeaderEntry = [string, string];

type SupportedHeaders = Pick<
  Headers,
  "append" | "set" | "get" | "has" | "delete" | "entries" | "keys" | "values" | typeof Symbol.iterator
>;

type SupportedResponse = Pick<
  Response,
  "status" | "statusText" | "ok" | "url" | "bodyUsed" | "redirected" | "bytes" | "arrayBuffer" | "text" | "json"
>;

const STANDARD_METHODS = new Set(["DELETE", "GET", "HEAD", "OPTIONS", "POST", "PUT"]);

function normalizeMethod(raw?: string): string {
  if (!raw) return "GET";
  const upper = String(raw).toUpperCase();
  return STANDARD_METHODS.has(upper) ? upper : String(raw);
}

function normalizeHeaderName(name: string): string {
  return String(name).toLowerCase();
}

function encodeBodyToBytes(body: BodyInit | null | undefined): Uint8Array {
  if (body === null || body === undefined) {
    return new Uint8Array(0);
  }
  if (body instanceof Uint8Array) {
    return body.slice();
  }
  if (body instanceof ArrayBuffer) {
    return new Uint8Array(body).slice();
  }
  if (ArrayBuffer.isView(body)) {
    return new Uint8Array(body.buffer, body.byteOffset, body.byteLength).slice();
  }
  return new TextEncoder().encode(String(body));
}

class SnowkiteHeaders implements SupportedHeaders {
  readonly #map = new Map<string, string[]>();

  constructor(init?: HeadersInit) {
    if (!init) return;
    if (init instanceof SnowkiteHeaders) {
      for (const [k, v] of init.#rawEntries()) {
        this.append(k, v);
      }
      return;
    }
    if (typeof (init as Iterable<unknown>)[Symbol.iterator] === "function") {
      for (const entry of init as Iterable<Iterable<string>>) {
        const pair = Array.from(entry);
        if (pair.length >= 2) {
          this.append(pair[0], pair[1]);
        }
      }
      return;
    }
    if (typeof init === "object") {
      for (const [k, v] of Object.entries(init as Record<string, string>)) {
        this.append(k, v);
      }
    }
  }

  append(name: string, value: string): void {
    const key = normalizeHeaderName(name);
    const val = String(value);
    const existing = this.#map.get(key);
    if (existing) {
      existing.push(val);
    } else {
      this.#map.set(key, [val]);
    }
  }

  set(name: string, value: string): void {
    this.#map.set(normalizeHeaderName(name), [String(value)]);
  }

  get(name: string): string | null {
    const values = this.#map.get(normalizeHeaderName(name));
    return values ? values.join(", ") : null;
  }

  has(name: string): boolean {
    return this.#map.has(normalizeHeaderName(name));
  }

  delete(name: string): void {
    this.#map.delete(normalizeHeaderName(name));
  }

  forEach<This = unknown>(
    callback: (this: This, value: string, key: string, parent: SnowkiteHeaders) => void,
    thisArg?: This,
  ): void {
    for (const [key, value] of this.entries()) {
      callback.call(thisArg as This, value, key, this);
    }
  }

  *entries(): IterableIterator<HeaderEntry> {
    const sortedKeys = Array.from(this.#map.keys()).sort();
    for (const key of sortedKeys) {
      const values = this.#map.get(key);
      if (values) {
        yield [key, values.join(", ")];
      }
    }
  }

  *keys(): IterableIterator<string> {
    for (const [key] of this.entries()) {
      yield key;
    }
  }

  *values(): IterableIterator<string> {
    for (const [, value] of this.entries()) {
      yield value;
    }
  }

  [Symbol.iterator](): IterableIterator<HeaderEntry> {
    return this.entries();
  }

  /** Internal helper preserving unmerged multi-value entries for host transport. */
  #rawEntries(): HeaderEntry[] {
    const out: HeaderEntry[] = [];
    for (const [key, values] of this.#map.entries()) {
      for (const value of values) {
        out.push([key, value]);
      }
    }
    return out;
  }

  toPairs(): HeaderEntry[] {
    return this.#rawEntries();
  }
}

class SnowkiteResponse implements SupportedResponse {
  readonly status: number;
  readonly statusText: string;
  readonly ok: boolean;
  readonly url: string;
  readonly headers: SnowkiteHeaders;
  readonly type = "basic";
  readonly redirected = false;
  #bytes: Uint8Array;
  #bodyUsed = false;

  constructor(body?: BodyInit | null, init?: ResponseInit & { url?: string }) {
    const status = init?.status ?? 200;
    this.status = status;
    this.statusText = init?.statusText ?? "";
    this.ok = status >= 200 && status < 300;
    this.url = init?.url ?? "";
    this.headers = new SnowkiteHeaders(init?.headers);
    this.#bytes = encodeBodyToBytes(body);
  }

  get bodyUsed(): boolean {
    return this.#bodyUsed;
  }

  #consume(): Promise<Uint8Array> {
    if (this.#bodyUsed) {
      return Promise.reject(new TypeError("Body has already been consumed."));
    }
    this.#bodyUsed = true;
    return Promise.resolve(this.#bytes);
  }

  bytes(): Promise<Uint8Array> {
    return this.#consume().then((b) => b.slice());
  }

  arrayBuffer(): Promise<ArrayBuffer> {
    return this.#consume().then((b) => b.slice().buffer);
  }

  text(): Promise<string> {
    return this.#consume().then((b) => new TextDecoder().decode(b));
  }

  json<T = unknown>(): Promise<T> {
    return this.text().then((t) => JSON.parse(t) as T);
  }

  clone(): SnowkiteResponse {
    if (this.#bodyUsed) {
      throw new TypeError("Response body is already used");
    }
    return new SnowkiteResponse(this.#bytes.slice(), {
      status: this.status,
      statusText: this.statusText,
      headers: this.headers.toPairs(),
      url: this.url,
    });
  }
}

function resolveInputUrl(input: RequestInfo | URL, pageUrl: string): string {
  let raw: string;
  if (typeof input === "string") {
    raw = input;
  } else if (input && typeof input === "object" && "url" in input && typeof input.url === "string") {
    raw = input.url;
  } else {
    raw = String(input);
  }
  return new URL(raw, pageUrl).href;
}

function normalizeRequestBody(
  body: BodyInit | null | undefined,
  headers: SnowkiteHeaders,
): string | Uint8Array | null {
  if (body === null || body === undefined) {
    return null;
  }
  if (body instanceof Uint8Array) {
    return body;
  }
  if (body instanceof ArrayBuffer) {
    return new Uint8Array(body);
  }
  if (ArrayBuffer.isView(body)) {
    return new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
  }
  if (typeof URLSearchParams !== "undefined" && body instanceof URLSearchParams) {
    if (!headers.has("content-type")) {
      headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
    }
    return body.toString();
  }
  if (!headers.has("content-type")) {
    headers.set("content-type", "text/plain;charset=UTF-8");
  }
  return String(body);
}

type RawResponse = {
  status: number;
  statusText: string;
  url: string;
  headers: ReadonlyArray<readonly [string, string]>;
  body: Uint8Array;
};

export type FetchIframe = (url: string, post?: IframePost) => Promise<RawResponse>;

interface PendingFetch {
  resolve: (response: RawResponse) => void;
  reject: (error: Error) => void;
}

export function installFetch(ctx: BootstrapContext): {
  fetchIframe: FetchIframe;
  resolveFetch: ResolveFetchHook;
  rejectFetch: RejectFetchHook;
} {
  const { core, global, initialPageState } = ctx;
  const pending = new Map<number, PendingFetch>();

  function fetch(input: RequestInfo | URL, init?: RequestInit): Promise<SnowkiteResponse> {
    let resolvedUrl: string;
    try {
      resolvedUrl = resolveInputUrl(input, initialPageState.pageUrl);
    } catch (err) {
      return Promise.reject(err instanceof Error ? err : new TypeError(String(err)));
    }

    const method = normalizeMethod(init?.method);
    const headers = new SnowkiteHeaders(init?.headers);
    const body = normalizeRequestBody(init?.body, headers);

    if ((method === "GET" || method === "HEAD") && body !== null) {
      return Promise.reject(new TypeError("Request with GET/HEAD method cannot have body."));
    }

    const id = core.enqueueFetch(resolvedUrl, method, headers.toPairs(), body, false);
    return new Promise<SnowkiteResponse>((resolve, reject) => {
      pending.set(id, {
        resolve: ({ body, ...meta }) => resolve(new SnowkiteResponse(body, meta)),
        reject,
      });
    });
  }

  const fetchIframe: FetchIframe = (url, post) => {
    const id = post
      ? core.enqueueFetch(url, "POST", [["content-type", post.contentType]], post.body, true)
      : core.enqueueFetch(url, "GET", [], null, true);
    return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
  };

  defineGlobals(global, {
    Headers: SnowkiteHeaders,
    Response: SnowkiteResponse,
    fetch,
  });

  return {
    fetchIframe,
    resolveFetch(
      id: number,
      status: number,
      statusText: string,
      url: string,
      headers: ReadonlyArray<readonly [string, string]>,
      body: Uint8Array,
    ): void {
      const entry = pending.get(id);
      if (!entry) return;
      pending.delete(id);
      entry.resolve({ status, statusText, url, headers, body });
    },
    rejectFetch(id: number, message: string): void {
      const entry = pending.get(id);
      if (!entry) return;
      pending.delete(id);
      entry.reject(new TypeError(message));
    },
  };
}
