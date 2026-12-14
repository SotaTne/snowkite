import { expect, test } from "vitest";

test("runs in a Snowkite page without Node globals", () => {
  expect(document.URL).toBe("https://snowkite.test/");
  expect("process" in globalThis).toBe(false);
});

test("does not share a document with async.test.ts", () => {
  expect(document.body.id).toBe("");
  document.body.id = "isolation";
});
