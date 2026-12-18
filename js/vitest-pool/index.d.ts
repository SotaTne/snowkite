import type { PoolRunnerInitializer } from "vitest/node";

export function snowkitePool(options: {
  /** Path to snowkite-test-runner, resolved from the working directory or PATH. */
  binary: string;
  /** Absolute URL of the empty page. Defaults to https://snowkite.test/. */
  url?: string;
  /** Wall-clock limit per file in milliseconds. Defaults to 30 seconds. */
  timeout?: number;
}): PoolRunnerInitializer;
