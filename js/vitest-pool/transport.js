import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { parse, stringify } from "devalue";

const execute = promisify(execFile);

// One request per process. The page returns the ordered events when it finishes.
export async function runPage(binary, source, request, { signal, timeout, url }) {
  const payload = stringify(request);
  const args = ["vitest"];
  if (url !== undefined) args.push("--url", url);
  const result = execute(binary, args, { signal, timeout, maxBuffer: 16 * 1024 * 1024 });
  result.child.stdin.on("error", error => {
    // execFile reports early exits with the runner's stderr.
    if (error.code !== "EPIPE") result.child.kill();
  });
  result.child.stdin.end(`globalThis.__snowkiteRequest = ${JSON.stringify(payload)};\n${source}`);
  const { stdout } = await result;
  const { error, events } = JSON.parse(stdout);
  if (error) throw new Error(error);
  return events.map(event => parse(event));
}
