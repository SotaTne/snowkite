import { test, expect } from "vitest";

test("uses a Snowkite document", () => {
  document.body.innerHTML = "<p>Ready</p>";
  expect(document.querySelector("p")?.textContent).toBe("Ready");
});
