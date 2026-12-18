import { fileURLToPath } from "node:url";
import { rolldown } from "rolldown";

const page = fileURLToPath(new URL("./page.js", import.meta.url));
const controller = fileURLToPath(import.meta.resolve("abort-controller/dist/abort-controller.mjs"));

// Vitest needs AbortController for TestContext.signal. Only inject it into
// Vitest's modules so tests see the actual Snowkite globals.
const runnerSignals = {
  name: "vitest-runner-signals",
  transform(code, id) {
    if (/\/vitest\/dist\//.test(id) && code.includes("new AbortController(")) {
      return `import { AbortController } from ${JSON.stringify(controller)};\n${code}`;
    }
  },
};

export async function bundle(filepath) {
  const build = await rolldown({
    input: page,
    platform: "browser",
    resolve: { alias: { "snowkite:spec": filepath } },
    plugins: [runnerSignals],
  });
  try {
    const { output } = await build.generate({
      format: "iife",
      codeSplitting: false,
    });
    return output[0].code;
  } finally {
    await build.close();
  }
}
