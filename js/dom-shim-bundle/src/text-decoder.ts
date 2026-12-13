import type { TextDecoder as WorkerdTextDecoder } from "@cloudflare/workers-types";
import {
  defineGlobals,
  type BootstrapContext,
  type HostCore,
  type TextDecodeOptions,
  type TextDecoderInput,
} from "./globals.ts";

export type TextDecoderHost = Pick<HostCore, "textEncodingName" | "decodeText">;

const viewConstructor = Uint8Array;
let host: TextDecoderHost;
let nextId = 0;

class TextDecoder implements WorkerdTextDecoder {
  #id: number;
  #encoding: string;
  #fatal: boolean;
  #ignoreBOM: boolean;

  constructor(label = "utf-8", options?: Partial<TextDecoderConstructorOptions>) {
    const encodingLabel = `${label}`;
    if (options != null && typeof options !== "object" && typeof options !== "function") {
      throw new TypeError("TextDecoder options must be an object");
    }
    this.#fatal = Boolean(options?.fatal);
    this.#ignoreBOM = Boolean(options?.ignoreBOM);
    const encoding = host.textEncodingName(encodingLabel);
    if (encoding === null) throw new RangeError("Unknown or unsupported text encoding");
    if (nextId > 0xffffffff) throw new RangeError("Too many TextDecoder instances");
    this.#encoding = encoding;
    this.#id = nextId++;
  }

  get encoding(): string {
    return this.#encoding.toLowerCase();
  }

  get fatal(): boolean {
    return this.#fatal;
  }

  get ignoreBOM(): boolean {
    return this.#ignoreBOM;
  }

  decode(input: TextDecoderInput = undefined, options?: TextDecodeOptions): string {
    return host.decodeText(
      this,
      this.#id,
      this.#encoding,
      this.#fatal,
      this.#ignoreBOM,
      input,
      options,
      viewConstructor,
    );
  }
}

Object.defineProperty(TextDecoder, "name", { value: "TextDecoder" });
Object.defineProperty(TextDecoder.prototype, Symbol.toStringTag, {
  value: "TextDecoder",
  configurable: true,
});
for (const name of ["encoding", "fatal", "ignoreBOM", "decode"]) {
  Object.defineProperty(TextDecoder.prototype, name, { enumerable: true });
}

// The vendored DOM shim captures the class while building the startup snapshot.
defineGlobals(globalThis as Record<string, unknown>, { TextDecoder }, { enumerable: false });

export function configureTextDecoder(core: TextDecoderHost): void {
  host = core;
}

export function installTextDecoder({ global }: BootstrapContext): void {
  defineGlobals(global, { TextDecoder }, { enumerable: false });
}
