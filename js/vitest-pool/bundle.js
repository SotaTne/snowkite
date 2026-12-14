import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const root = fileURLToPath(new URL(".", import.meta.url));

// Vitest uses AbortController for TestContext.signal. Keep this dependency
// local to the runner so test code sees only the APIs available in Snowkite.
const runnerSignals = {
  name: "vitest-runner-signals",
  setup(build) {
    build.onLoad({ filter: /@vitest[\\/]runner[\\/]dist[\\/].*\.js$/ }, async ({ path }) => ({
      contents: `import { AbortController } from ${JSON.stringify(
        fileURLToPath(import.meta.resolve("abort-controller/dist/abort-controller.mjs")),
      )};\n${await readFile(path, "utf8")}`,
    }));
  },
};

export async function bundle(config, spec, type, providedContext) {
  if (config.setupFiles?.length || config.globals || config.coverage?.enabled) {
    throw new Error("Snowkite does not support setupFiles, globals or coverage");
  }
  const state = { config, filepath: spec.filepath, providedContext };
  // JSON loses the RegExp supplied by vitest -t.
  const pattern = spec.testNamePattern ?? config.testNamePattern;
  const filter = pattern instanceof RegExp ? [pattern.source, pattern.flags] : null;
  const { outputFiles } = await build({
    stdin: {
      contents: `import { run } from "./page.js";
        run(${JSON.stringify({ spec, type, filter })}, () => import(${JSON.stringify(spec.filepath)}));`,
      resolveDir: root,
    },
    banner: { js: `globalThis.__vitest_worker__ = ${JSON.stringify(state)};` },
    plugins: [runnerSignals],
    write: false,
    bundle: true,
    format: "iife",
    platform: "browser",
  });
  return outputFiles[0].contents;
}
