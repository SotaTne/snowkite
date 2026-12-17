import type { TextEncoder as WorkerdTextEncoder } from "@cloudflare/workers-types";
import { defineGlobals } from "./globals.ts";

// Use the typed array's internal kind and length, even for cross-realm views.
const typedArray = Object.getPrototypeOf(Uint8Array.prototype);
const kind = Object.getOwnPropertyDescriptor(typedArray, Symbol.toStringTag)!.get!;
const length = Object.getOwnPropertyDescriptor(typedArray, "length")!.get!;

function writeUtf8(input: string, output: Uint8Array) {
  const capacity = length.call(output);
  let read = 0;
  let written = 0;
  while (read < input.length && written < capacity) {
    let point = input.codePointAt(read)!;
    // codePointAt combines valid pairs, leaving only lone surrogates in this range.
    if (point >= 0xd800 && point <= 0xdfff) point = 0xfffd;
    const size = point < 0x80 ? 1 : point < 0x800 ? 2 : point < 0x10000 ? 3 : 4;
    if (written + size > capacity) break;

    if (size === 1) {
      output[written++] = point;
    } else {
      const prefix = size === 2 ? 0xc0 : size === 3 ? 0xe0 : 0xf0;
      output[written++] = prefix | (point >> (6 * (size - 1)));
      for (let shift = 6 * (size - 2); shift >= 0; shift -= 6) {
        output[written++] = 0x80 | ((point >> shift) & 0x3f);
      }
    }
    read += size === 4 ? 2 : 1;
  }
  return { read, written };
}

class TextEncoder implements WorkerdTextEncoder {
  readonly #encoding = "utf-8";

  get encoding(): string {
    return this.#encoding;
  }

  encode(input = ""): Uint8Array {
    void this.#encoding;
    const source = `${input}`;
    // At most three UTF-8 bytes per UTF-16 code unit.
    const bytes = new Uint8Array(source.length * 3);
    const { written } = writeUtf8(source, bytes);
    return written === bytes.length ? bytes : bytes.slice(0, written);
  }

  encodeInto(input: string, destination: Uint8Array) {
    void this.#encoding;
    const source = `${input}`;
    if (kind.call(destination) !== "Uint8Array") {
      throw new TypeError("Expected a Uint8Array destination");
    }
    return writeUtf8(source, destination);
  }
}

Object.defineProperty(TextEncoder, "name", { value: "TextEncoder" });
Object.defineProperty(TextEncoder.prototype, Symbol.toStringTag, {
  value: "TextEncoder",
  configurable: true,
});
for (const name of ["encoding", "encode", "encodeInto"]) {
  Object.defineProperty(TextEncoder.prototype, name, { enumerable: true });
}
defineGlobals(globalThis as Record<string, unknown>, { TextEncoder }, { enumerable: false });
