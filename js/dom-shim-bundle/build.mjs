import { mkdir } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { rolldown } from "rolldown";

const __dirname = dirname(fileURLToPath(import.meta.url));
const ENTRY = resolve(__dirname, "src/entry.ts");
const DIST_DIR = resolve(__dirname, "dist");
const OUT_FILE = resolve(DIST_DIR, "dom-shim.bundle.js");

const INTERNAL_STATE_STUB = resolve(__dirname, "src/internal-state.ts");
const OTEL_STUB = resolve(__dirname, "src/otel-stub.ts");
const EDITING_STUB = resolve(__dirname, "src/editing-stub.ts");

const INTERNAL_STATE_RE = /(^|\/)internal-state(\.js|\.ts)?$/;
const EDITING_IMPL_RE = /(^|\/)editing\/implementation(\.js|\.ts)?$/;

/** @type {import("rolldown").Plugin} */
const snowkiteStubsPlugin = {
  name: "snowkite-dom-shim-stubs",
  resolveId(source) {
    if (source === "@opentelemetry/api") {
      return OTEL_STUB;
    }
    if (INTERNAL_STATE_RE.test(source)) {
      return INTERNAL_STATE_STUB;
    }
    if (EDITING_IMPL_RE.test(source)) {
      return EDITING_STUB;
    }
    return null;
  },
};

async function main() {
  await mkdir(DIST_DIR, { recursive: true });

  const bundle = await rolldown({
    input: ENTRY,
    plugins: [snowkiteStubsPlugin],
  });

  const result = await bundle.write({
    file: OUT_FILE,
    format: "iife",
    minify: true,
  });

  await bundle.close();

  const chunk = result.output[0];
  const kib = (chunk.code.length / 1024).toFixed(1);
  console.log(`[snowkite-dom-shim] bundled ${chunk.code.length} chars (${kib} KiB) -> ${OUT_FILE}`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
