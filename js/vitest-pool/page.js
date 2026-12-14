import { startTests, collectTests } from "vitest/internal/browser";
import { parse, stringify } from "devalue";

async function run({ type, ctx }) {
  const { config, files, providedContext } = ctx;
  globalThis.__vitest_worker__ = { config, ctx, filepath: files[0].filepath, providedContext };
  // Tasks refer to their parent suite and file. Capture each cyclic graph
  // before Vitest mutates it again and replay in order on the Node side.
  const events = [];
  const runner = {
    config,
    pool: ctx.pool,
    importFile: () => import("snowkite:spec"),
    onCollectStart: file => events.push(stringify(["onQueued", file])),
    onCollected: files => events.push(stringify(["onCollected", files])),
    onTaskUpdate: async (packs, updates) => events.push(stringify(["onTaskUpdate", packs, updates])),
  };
  try {
    if (config.setupFiles?.length || config.globals || config.coverage?.enabled) {
      throw new Error("Snowkite does not support setupFiles, globals or coverage");
    }
    await (type === "collect" ? collectTests : startTests)(files, runner);
    globalThis.__snowkiteResult = JSON.stringify({ events });
  } catch (error) {
    globalThis.__snowkiteResult = JSON.stringify({ error: String(error?.stack ?? error) });
  }
}

run(parse(globalThis.__snowkiteRequest));
