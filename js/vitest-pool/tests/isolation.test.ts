import { expect, test } from "vitest";

test("runs in a Snowkite page without Node globals", () => {
  expect(document.URL).toBe("https://example.test/app/");
  const link = document.createElement("a");
  link.href = "child";
  expect(link.href).toBe("https://example.test/app/child");
  expect("process" in globalThis).toBe(false);
});

test("does not share a document with async.test.ts", () => {
  expect(document.body.id).toBe("");
  document.body.id = "isolation";
});
