import { describe, expect, test } from "vitest";

describe("Snowkite page", () => {
  test("starts with an empty document", () => {
    expect(document.body.children.length).toBe(0);
    expect("process" in globalThis).toBe(false);
  });

  test("decodes Shift_JIS after a timer", async () => {
    const bytes: Uint8Array = Uint8Array.of(0x82, 0xa0);
    await new Promise(resolve => setTimeout(resolve, 5));
    expect(new TextDecoder("shift_jis").decode(bytes)).toBe("あ");
  });
});
