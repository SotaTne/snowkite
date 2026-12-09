import type { TextDecoder as WorkerdTextDecoder } from "@cloudflare/workers-types";

import {
  defineGlobals,
  type BootstrapContext,
  type HostCore,
  type TextDecoderInput,
  type TextDecodeOptions,
} from "./globals.ts";

export type TextDecoderHost = Pick<HostCore, "createTextDecoder" | "decodeText">;

const viewConstructor = Uint8Array;
let host: TextDecoderHost;

class TextDecoder implements WorkerdTextDecoder {
  #handle: object;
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
    const [encoding, handle] = host.createTextDecoder(encodingLabel, this.#fatal, this.#ignoreBOM);
    this.#encoding = encoding;
    this.#handle = handle;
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
    return host.decodeText(this.#handle, input, options, viewConstructor);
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

export function setTextDecoderHost(core: TextDecoderHost): void {
  host = core;
}

export function installTextDecoder({ core, global }: BootstrapContext): void {
  setTextDecoderHost(core);
  defineGlobals(global, { TextDecoder }, { enumerable: false });
}
