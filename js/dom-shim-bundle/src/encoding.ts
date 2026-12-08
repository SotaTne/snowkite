// Encoding Standard `TextEncoder` / `TextDecoder`.
//
// Decoding is delegated to the Rust host (`encoding_rs`, see `crates/snowkite-v8/src/encoding.rs`)
// so every WHATWG label, legacy multi-byte table, `fatal` mode, BOM rule and `stream: true`
// behaves like a browser. The classes are defined at module load (they are captured by
// dom-shim before any page script runs and live inside the V8 snapshot); the host backend is
// bound later, once per isolate, by `bindTextDecoderBackend(core)`.

/** Subset of the private Rust `core` object used by `TextDecoder`. */
export interface TextDecoderHost {
  /** Canonical lowercase name for `label`, or `null` when unsupported. */
  textDecoderEncoding: (label: string) => string | null;
  /** New streaming decoder handle, or `-1` when `label` is unsupported. */
  textDecoderNew: (label: string, fatal: boolean, ignoreBOM: boolean) => number;
  /** Decoded text, or `null` when `fatal` decoding hit a malformed sequence. */
  textDecoderDecode: (id: number, bytes: Uint8Array, last: boolean) => string | null;
  textDecoderFree: (id: number) => void;
}

let host: TextDecoderHost | null = null;
let registry: FinalizationRegistry<number> | null = null;

export function bindTextDecoderBackend(core: TextDecoderHost): void {
  host = core;
  registry = null;
}

function backend(): TextDecoderHost {
  if (host === null) {
    throw new TypeError("TextDecoder backend is not available before bootstrap");
  }
  return host;
}

function readFlag(options: unknown, key: string): boolean {
  if (options === undefined || options === null) return false;
  if (typeof options !== "object" && typeof options !== "function") {
    throw new TypeError("The options argument must be an object");
  }
  return Boolean((options as Record<string, unknown>)[key]);
}

function toBytes(input: unknown): Uint8Array {
  if (input === undefined) return new Uint8Array(0);
  // A detached buffer reports `byteLength === 0` but cannot be wrapped; treat it as empty input.
  if (
    (input instanceof ArrayBuffer ||
      (typeof SharedArrayBuffer === "function" && input instanceof SharedArrayBuffer) ||
      ArrayBuffer.isView(input)) &&
    input.byteLength === 0
  ) {
    return new Uint8Array(0);
  }
  if (input instanceof ArrayBuffer || (typeof SharedArrayBuffer === "function" && input instanceof SharedArrayBuffer)) {
    return new Uint8Array(input);
  }
  if (ArrayBuffer.isView(input)) {
    return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  }
  throw new TypeError("The input must be an ArrayBuffer or ArrayBufferView");
}

export class TextDecoder {
  readonly #encoding: string;
  readonly #fatal: boolean;
  readonly #ignoreBOM: boolean;
  readonly #handle: number;

  constructor(label: unknown = "utf-8", options: unknown = {}) {
    const h = backend();
    const name = h.textDecoderEncoding(String(label));
    if (name === null) {
      throw new RangeError(`The encoding label provided ('${String(label)}') is invalid.`);
    }
    this.#fatal = readFlag(options, "fatal");
    this.#ignoreBOM = readFlag(options, "ignoreBOM");
    this.#encoding = name;
    this.#handle = h.textDecoderNew(name, this.#fatal, this.#ignoreBOM);
    if (this.#handle < 0) {
      throw new RangeError(`The encoding label provided ('${String(label)}') is invalid.`);
    }
    registry ??= new FinalizationRegistry<number>((id) => host?.textDecoderFree(id));
    registry.register(this, this.#handle);
  }

  get encoding(): string {
    return this.#encoding;
  }

  get fatal(): boolean {
    return this.#fatal;
  }

  get ignoreBOM(): boolean {
    return this.#ignoreBOM;
  }

  decode(input: unknown = undefined, options: unknown = {}): string {
    const stream = readFlag(options, "stream");
    const text = backend().textDecoderDecode(this.#handle, toBytes(input), !stream);
    if (text === null) {
      throw new TypeError("The encoded data was not valid for encoding " + this.#encoding);
    }
    return text;
  }
}

export class TextEncoder {
  /** Brand: accessing a private field on a foreign `this` throws `TypeError`, as WebIDL requires. */
  readonly #brand = true;

  get encoding(): string {
    void this.#brand;
    return "utf-8";
  }

  encode(input: unknown = ""): Uint8Array {
    void this.#brand;
    const str = String(input);
    const out = new Uint8Array(str.length * 3);
    return out.slice(0, encodeInto(str, out).written);
  }

  encodeInto(source: unknown, destination: Uint8Array): { read: number; written: number } {
    void this.#brand;
    if (!(destination instanceof Uint8Array)) {
      throw new TypeError("The destination must be a Uint8Array");
    }
    return encodeInto(String(source), destination);
  }
}

/** UTF-8 encode `str` into `out`, replacing lone surrogates with U+FFFD, never splitting a scalar. */
function encodeInto(str: string, out: Uint8Array): { read: number; written: number } {
  let read = 0;
  let written = 0;
  while (read < str.length) {
    let cp = str.charCodeAt(read);
    let units = 1;
    if (cp >= 0xd800 && cp <= 0xdbff) {
      const next = read + 1 < str.length ? str.charCodeAt(read + 1) : 0;
      if (next >= 0xdc00 && next <= 0xdfff) {
        cp = 0x10000 + ((cp - 0xd800) << 10) + (next - 0xdc00);
        units = 2;
      } else {
        cp = 0xfffd;
      }
    } else if (cp >= 0xdc00 && cp <= 0xdfff) {
      cp = 0xfffd;
    }
    const size = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
    if (written + size > out.length) break;
    if (size === 1) {
      out[written] = cp;
    } else if (size === 2) {
      out[written] = 0xc0 | (cp >> 6);
      out[written + 1] = 0x80 | (cp & 0x3f);
    } else if (size === 3) {
      out[written] = 0xe0 | (cp >> 12);
      out[written + 1] = 0x80 | ((cp >> 6) & 0x3f);
      out[written + 2] = 0x80 | (cp & 0x3f);
    } else {
      out[written] = 0xf0 | (cp >> 18);
      out[written + 1] = 0x80 | ((cp >> 12) & 0x3f);
      out[written + 2] = 0x80 | ((cp >> 6) & 0x3f);
      out[written + 3] = 0x80 | (cp & 0x3f);
    }
    written += size;
    read += units;
  }
  return { read, written };
}

for (const [cls, tag] of [
  [TextDecoder, "TextDecoder"],
  [TextEncoder, "TextEncoder"],
] as const) {
  Object.defineProperty(cls.prototype, Symbol.toStringTag, { value: tag, configurable: true });
  // WebIDL operations and attributes are enumerable; class syntax defines them as non-enumerable.
  for (const key of Object.getOwnPropertyNames(cls.prototype)) {
    if (key === "constructor") continue;
    const desc = Object.getOwnPropertyDescriptor(cls.prototype, key)!;
    Object.defineProperty(cls.prototype, key, { ...desc, enumerable: true });
  }
  // The bundler may rename the classes to avoid collisions; keep the public name stable.
  Object.defineProperty(cls, "name", { value: tag, configurable: true });
}
