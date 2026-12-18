import { defineConfig } from "vitest/config";
import { snowkitePool } from "./index.js";

export default defineConfig({
  test: {
    pool: snowkitePool({
      binary: "../../target/ci/snowkite-test-runner",
      url: "https://example.test/app/",
    }),
  },
});
