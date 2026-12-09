import type { TextDecoder as WorkerdTextDecoder } from "@cloudflare/workers-types";

import {
  defineGlobals,
  type BootstrapContext,
  type DecodeText,
  type HostCore,
  type TextDecoderInput,
  type TextDecodeOptions,
} from "./globals.ts";

const viewConstructor = Uint8Array;
let createDecoder: HostCore["createTextDecoder"];

class TextDecoder implements WorkerdTextDecoder {
  #decode: DecodeText;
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
    const decoder = createDecoder(encodingLabel, this.#fatal, this.#ignoreBOM);
    this.#encoding = decoder[0];
    this.#decode = decoder[1];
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

  decode(
    input: TextDecoderInput | undefined = undefined,
    options?: TextDecodeOptions,
  ): string {
    return this.#decode(input, options, viewConstructor);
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

// Kitesurf captures TextDecoder while evaluating the bundle for the V8 snapshot.
defineGlobals(globalThis as Record<string, unknown>, { TextDecoder }, { enumerable: false });

export function setTextDecoderFactory(factory: HostCore["createTextDecoder"]): void {
  createDecoder = factory;
}

export function installTextDecoder({ core, global }: BootstrapContext): void {
  setTextDecoderFactory(core.createTextDecoder);
  defineGlobals(global, { TextDecoder }, { enumerable: false });
}
