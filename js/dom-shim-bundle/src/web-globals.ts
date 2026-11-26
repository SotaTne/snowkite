// Minimal Web Platform globals required by dom-shim inside a bare V8 isolate
// (where only ECMAScript built-ins exist before Snowkite's runtime installs full Web APIs).

const g = globalThis as Record<string, unknown>;

if (typeof g.queueMicrotask !== "function") {
  g.queueMicrotask = (cb: () => void): void => {
    Promise.resolve().then(cb);
  };
}

if (typeof g.performance !== "object" || g.performance === null) {
  const origin = Date.now();
  g.performance = {
    timeOrigin: origin,
    now: () => Date.now() - origin,
  };
}

if (typeof g.TextEncoder !== "function") {
  class SimpleTextEncoder {
    readonly encoding = "utf-8";
    encode(input = ""): Uint8Array {
      const str = String(input);
      const out: number[] = [];
      for (let i = 0; i < str.length; i++) {
        let code = str.charCodeAt(i);
        if (code < 0x80) {
          out.push(code);
        } else if (code < 0x800) {
          out.push(0xc0 | (code >> 6), 0x80 | (code & 0x3f));
        } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < str.length) {
          const next = str.charCodeAt(++i);
          code = 0x10000 + ((code - 0xd800) << 10) + (next - 0xdc00);
          out.push(
            0xf0 | (code >> 18),
            0x80 | ((code >> 12) & 0x3f),
            0x80 | ((code >> 6) & 0x3f),
            0x80 | (code & 0x3f),
          );
        } else {
          out.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 0x3f), 0x80 | (code & 0x3f));
        }
      }
      return new Uint8Array(out);
    }
  }
  g.TextEncoder = SimpleTextEncoder;
}

if (typeof g.TextDecoder !== "function") {
  class SimpleTextDecoder {
    readonly encoding: string;
    constructor(label = "utf-8") {
      this.encoding = String(label).toLowerCase();
    }
    decode(input?: ArrayBufferView | ArrayBuffer): string {
      if (!input) return "";
      const bytes =
        input instanceof ArrayBuffer
          ? new Uint8Array(input)
          : new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
      let out = "";
      for (let i = 0; i < bytes.length; ) {
        const b0 = bytes[i++];
        if (b0 < 0x80) {
          out += String.fromCharCode(b0);
        } else if ((b0 & 0xe0) === 0xc0 && i < bytes.length) {
          const b1 = bytes[i++];
          out += String.fromCharCode(((b0 & 0x1f) << 6) | (b1 & 0x3f));
        } else if ((b0 & 0xf0) === 0xe0 && i + 1 < bytes.length) {
          const b1 = bytes[i++];
          const b2 = bytes[i++];
          out += String.fromCharCode(((b0 & 0x0f) << 12) | ((b1 & 0x3f) << 6) | (b2 & 0x3f));
        } else if ((b0 & 0xf8) === 0xf0 && i + 2 < bytes.length) {
          const b1 = bytes[i++];
          const b2 = bytes[i++];
          const b3 = bytes[i++];
          const cp =
            (((b0 & 0x07) << 18) | ((b1 & 0x3f) << 12) | ((b2 & 0x3f) << 6) | (b3 & 0x3f)) -
            0x10000;
          out += String.fromCharCode(0xd800 + (cp >> 10), 0xdc00 + (cp & 0x3ff));
        } else {
          out += "\ufffd";
        }
      }
      return out;
    }
  }
  g.TextDecoder = SimpleTextDecoder;
}

if (typeof g.URLSearchParams !== "function") {
  class SimpleURLSearchParams {
    #pairs: [string, string][] = [];
    constructor(init?: string | Record<string, string> | Iterable<[string, string]>) {
      if (typeof init === "string") {
        const s = init.startsWith("?") ? init.slice(1) : init;
        if (s.length > 0) {
          for (const part of s.split("&")) {
            const idx = part.indexOf("=");
            const k = idx >= 0 ? part.slice(0, idx) : part;
            const v = idx >= 0 ? part.slice(idx + 1) : "";
            this.#pairs.push([
              decodeURIComponent(k.replace(/\+/g, " ")),
              decodeURIComponent(v.replace(/\+/g, " ")),
            ]);
          }
        }
      } else if (init && typeof init === "object") {
        if (Symbol.iterator in init) {
          for (const [k, v] of init as Iterable<[string, string]>) {
            this.#pairs.push([String(k), String(v)]);
          }
        } else {
          for (const [k, v] of Object.entries(init)) {
            this.#pairs.push([k, String(v)]);
          }
        }
      }
    }
    append(name: string, value: string): void {
      this.#pairs.push([String(name), String(value)]);
    }
    delete(name: string): void {
      this.#pairs = this.#pairs.filter(([k]) => k !== name);
    }
    get(name: string): string | null {
      const found = this.#pairs.find(([k]) => k === name);
      return found ? found[1] : null;
    }
    getAll(name: string): string[] {
      return this.#pairs.filter(([k]) => k === name).map(([, v]) => v);
    }
    has(name: string): boolean {
      return this.#pairs.some(([k]) => k === name);
    }
    set(name: string, value: string): void {
      const idx = this.#pairs.findIndex(([k]) => k === name);
      if (idx >= 0) {
        this.#pairs[idx][1] = String(value);
        this.#pairs = this.#pairs.filter(([k], i) => i === idx || k !== name);
      } else {
        this.#pairs.push([String(name), String(value)]);
      }
    }
    entries(): IterableIterator<[string, string]> {
      return this.#pairs[Symbol.iterator]();
    }
    [Symbol.iterator](): IterableIterator<[string, string]> {
      return this.entries();
    }
    toString(): string {
      return this.#pairs
        .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
        .join("&");
    }
  }
  g.URLSearchParams = SimpleURLSearchParams;
}

if (typeof g.URL !== "function") {
  const URL_RE = /^([a-zA-Z][a-zA-Z0-9+.-]*:)(?:\/\/([^/?#]*))?([^?#]*)(\?[^#]*)?(#.*)?$/;

  function normalizePath(path: string): string {
    const out: string[] = [];
    for (const seg of path.split("/")) {
      if (seg === "" || seg === ".") continue;
      if (seg === "..") out.pop();
      else out.push(seg);
    }
    return "/" + out.join("/") + (path.endsWith("/") && out.length > 0 ? "/" : "");
  }

  class SimpleURL {
    #protocol = "";
    #username = "";
    #password = "";
    #hostname = "";
    #port = "";
    #pathname = "/";
    #search = "";
    #hash = "";
    #searchParams: InstanceType<typeof URLSearchParams>;

    constructor(url: string, base?: string | SimpleURL) {
      let input = String(url).trim();
      const baseStr = base !== undefined ? String(base).trim() : undefined;
      let match = URL_RE.exec(input);
      if (!match && baseStr) {
        const bm = URL_RE.exec(baseStr);
        if (!bm) throw new TypeError(`Invalid base URL: ${baseStr}`);
        const bProto = bm[1];
        const bAuth = bm[2] ?? "";
        const bPath = bm[3] || "/";
        if (input.startsWith("//")) {
          input = `${bProto}${input}`;
        } else if (input.startsWith("/")) {
          input = `${bProto}//${bAuth}${input}`;
        } else if (input.startsWith("?")) {
          input = `${bProto}//${bAuth}${bPath}${input}`;
        } else if (input.startsWith("#")) {
          input = `${bProto}//${bAuth}${bPath}${bm[4] ?? ""}${input}`;
        } else {
          const dir = bPath.slice(0, bPath.lastIndexOf("/") + 1);
          input = `${bProto}//${bAuth}${normalizePath(dir + input)}`;
        }
        match = URL_RE.exec(input);
      }
      if (!match) throw new TypeError(`Invalid URL: ${url}`);
      this.#protocol = match[1].toLowerCase();
      const authority = match[2] ?? "";
      let hostport = authority;
      const atIdx = authority.lastIndexOf("@");
      if (atIdx >= 0) {
        const userinfo = authority.slice(0, atIdx);
        hostport = authority.slice(atIdx + 1);
        const colon = userinfo.indexOf(":");
        if (colon >= 0) {
          this.#username = userinfo.slice(0, colon);
          this.#password = userinfo.slice(colon + 1);
        } else {
          this.#username = userinfo;
        }
      }
      const colonIdx = hostport.lastIndexOf(":");
      if (colonIdx >= 0 && !hostport.endsWith("]")) {
        this.#hostname = hostport.slice(0, colonIdx).toLowerCase();
        this.#port = hostport.slice(colonIdx + 1);
      } else {
        this.#hostname = hostport.toLowerCase();
      }
      this.#pathname = match[3] || (authority ? "/" : "");
      this.#search = match[4] && match[4] !== "?" ? match[4] : "";
      this.#hash = match[5] && match[5] !== "#" ? match[5] : "";
      const USP = g.URLSearchParams as typeof URLSearchParams;
      this.#searchParams = new USP(this.#search);
    }

    get protocol(): string {
      return this.#protocol;
    }
    set protocol(v: string) {
      this.#protocol = v.endsWith(":") ? v.toLowerCase() : `${v.toLowerCase()}:`;
    }

    get username(): string {
      return this.#username;
    }
    set username(v: string) {
      this.#username = String(v);
    }

    get password(): string {
      return this.#password;
    }
    set password(v: string) {
      this.#password = String(v);
    }

    get hostname(): string {
      return this.#hostname;
    }
    set hostname(v: string) {
      this.#hostname = String(v).toLowerCase();
    }

    get port(): string {
      return this.#port;
    }
    set port(v: string) {
      this.#port = String(v);
    }

    get pathname(): string {
      return this.#pathname;
    }
    set pathname(v: string) {
      this.#pathname = String(v);
    }

    get search(): string {
      return this.#search;
    }
    set search(v: string) {
      const s = String(v);
      this.#search = s && !s.startsWith("?") ? `?${s}` : s === "?" ? "" : s;
    }

    get hash(): string {
      return this.#hash;
    }
    set hash(v: string) {
      const s = String(v);
      this.#hash = s && !s.startsWith("#") ? `#${s}` : s === "#" ? "" : s;
    }

    get searchParams(): InstanceType<typeof URLSearchParams> {
      return this.#searchParams;
    }

    get host(): string {
      return this.#port ? `${this.#hostname}:${this.#port}` : this.#hostname;
    }

    get origin(): string {
      if (this.#protocol === "http:" || this.#protocol === "https:") {
        return `${this.#protocol}//${this.host}`;
      }
      return "null";
    }

    get href(): string {
      const auth =
        this.#username || this.#password
          ? `${this.#username}${this.#password ? `:${this.#password}` : ""}@`
          : "";
      const hostPart = this.#hostname ? `//${auth}${this.host}` : "";
      return `${this.#protocol}${hostPart}${this.#pathname}${this.#search}${this.#hash}`;
    }

    toString(): string {
      return this.href;
    }

    static canParse(url: string, base?: string): boolean {
      try {
        new SimpleURL(url, base);
        return true;
      } catch {
        return false;
      }
    }
  }
  g.URL = SimpleURL;
}

if (typeof g.DOMException !== "function") {
  class SimpleDOMException extends Error {
    readonly code: number;
    constructor(message = "", name = "Error") {
      super(String(message));
      this.name = String(name);
      this.code = 0;
    }
  }
  g.DOMException = SimpleDOMException;
}

if (typeof g.Blob !== "function") {
  class SimpleBlob {
    readonly #bytes: Uint8Array;
    readonly type: string;
    constructor(parts: unknown[] = [], options?: { type?: string }) {
      const enc = new (g.TextEncoder as typeof TextEncoder)();
      const chunks: Uint8Array[] = [];
      let total = 0;
      for (const p of parts) {
        let u8: Uint8Array;
        if (p instanceof Uint8Array) {
          u8 = p;
        } else if (p instanceof ArrayBuffer) {
          u8 = new Uint8Array(p);
        } else if (ArrayBuffer.isView(p)) {
          u8 = new Uint8Array(p.buffer, p.byteOffset, p.byteLength);
        } else if (p instanceof SimpleBlob) {
          u8 = p.#bytes;
        } else {
          u8 = enc.encode(String(p));
        }
        chunks.push(u8);
        total += u8.length;
      }
      const out = new Uint8Array(total);
      let off = 0;
      for (const c of chunks) {
        out.set(c, off);
        off += c.length;
      }
      this.#bytes = out;
      this.type = options?.type ? String(options.type).toLowerCase() : "";
    }
    get size(): number {
      return this.#bytes.length;
    }
    async arrayBuffer(): Promise<ArrayBuffer> {
      return this.#bytes.slice().buffer;
    }
    async text(): Promise<string> {
      const dec = new (g.TextDecoder as typeof TextDecoder)();
      return dec.decode(this.#bytes);
    }
    slice(start = 0, end = this.#bytes.length, contentType = ""): SimpleBlob {
      return new SimpleBlob([this.#bytes.slice(start, end)], { type: contentType });
    }
  }
  g.Blob = SimpleBlob;
}

if (typeof g.File !== "function") {
  const BaseBlob = g.Blob as new (parts?: unknown[], options?: { type?: string }) => object;
  class SimpleFile extends BaseBlob {
    readonly name: string;
    readonly lastModified: number;
    constructor(
      parts: unknown[],
      name: string,
      options?: { type?: string; lastModified?: number },
    ) {
      super(parts, options);
      this.name = String(name);
      this.lastModified =
        options?.lastModified !== undefined ? Number(options.lastModified) : Date.now();
    }
  }
  g.File = SimpleFile;
}
