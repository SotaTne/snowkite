import { EventEmitter } from "node:events";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { bundle } from "./bundle.js";
import { createBirpc } from "birpc";
import { parse } from "flatted";

const execute = promisify(execFile);

export function snowkitePool({ binary = "snowkite-test-runner", timeout = 30000 } = {}) {
  return {
    name: "snowkite",
    createPoolWorker: () => new SnowkiteWorker(binary, timeout),
  };
}

class SnowkiteWorker extends EventEmitter {
  name = "snowkite";
  controller = new AbortController();

  constructor(binary, timeout) {
    super();
    this.binary = binary;
    this.timeout = timeout;
    this.rpc = createBirpc({ onCancel: () => this.controller.abort() }, {
      post: data => this.emit("message", data),
      on: receive => this.receive = receive,
    });
  }

  async start() {}
  async stop() {
    this.controller.abort();
    this.rpc.$close();
  }
  deserialize(message) { return message; }

  reply(type, error) {
    this.emit("message", { __vitest_worker_response__: true, type, error });
  }

  send(message) {
    if (!message.__vitest_worker_request__) return this.receive(message);
    switch (message.type) {
      case "start":
        this.config = message.context.config;
        return this.reply("started");
      case "stop":
        return this.reply("stopped");
      case "cancel":
        return this.controller.abort();
      case "run":
      case "collect":
        this.run(message).then(
          () => this.reply("testfileFinished"),
          error => this.reply("testfileFinished", error),
        );
    }
  }

  async run({ context, type }) {
    for (const spec of context.files) {
      const source = await bundle(this.config, spec, type, context.providedContext);
      const result = execute(this.binary, ["vitest"], {
        signal: this.controller.signal,
        timeout: this.timeout,
        maxBuffer: 16 * 1024 * 1024,
      });
      result.child.stdin.on("error", error => {
        if (error.code !== "EPIPE") this.emit("error", error);
      });
      result.child.stdin.end(source);
      const { stdout } = await result;
      const { error, events } = JSON.parse(stdout);
      if (error) throw new Error(error);
      for (const event of events) {
        const [method, ...args] = parse(event);
        if (!["onQueued", "onCollected", "onTaskUpdate"].includes(method)) {
          throw new Error("Unexpected Snowkite test event");
        }
        await this.rpc[method](...args);
      }
    }
  }
}
