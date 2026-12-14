import { startTests, collectTests } from "@vitest/runner";
import { stringify } from "flatted";

export async function run({ spec, type, filter }, importFile) {
  if (filter) spec.testNamePattern = new RegExp(...filter);
  // Tasks refer to their parent suite and file. Capture each cyclic graph
  // before Vitest mutates it again and replay in order on the Node side.
  const events = [];
  const runner = {
    config: globalThis.__vitest_worker__.config,
    pool: "snowkite",
    importFile,
    onCollectStart: file => events.push(stringify(["onQueued", file])),
    onCollected: files => events.push(stringify(["onCollected", files])),
    onTaskUpdate: async (packs, updates) => events.push(stringify(["onTaskUpdate", packs, updates])),
  };
  try {
    await (type === "collect" ? collectTests : startTests)([spec], runner);
    globalThis.__snowkiteResult = JSON.stringify({ events });
  } catch (error) {
    globalThis.__snowkiteResult = JSON.stringify({ error: String(error?.stack ?? error) });
  }
}
