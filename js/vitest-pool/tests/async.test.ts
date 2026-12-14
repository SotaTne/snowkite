import { expect, test } from "vitest";

test("waits for a page timer before completing the test", async () => {
  // Both files mark the document so either execution order detects reuse.
  expect(document.body.id).toBe("");
  document.body.id = "async";
  const result = await new Promise<string>(resolve => {
    setTimeout(() => resolve(document.body.id), 5);
  });
  expect(result).toBe("async");
});
