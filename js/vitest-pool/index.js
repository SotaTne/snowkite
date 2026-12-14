import { EventEmitter } from "node:events";
import { createBirpc } from "birpc";
import { bundle } from "./bundle.js";
import { runPage } from "./transport.js";

export function snowkitePool({ binary, url, timeout = 30000 }) {
  if (typeof binary !== "string" || !binary.trim()) {
    throw new TypeError("snowkitePool requires a non-empty binary path");
  }
  return {
    name: "snowkite",
    createPoolWorker: () => new SnowkiteWorker(binary, url, timeout),
  };
}

class SnowkiteWorker extends EventEmitter {
  name = "snowkite";
  controller = new AbortController();

  constructor(binary, url, timeout) {
    super();
    this.binary = binary;
    this.url = url;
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
        this.context = { ...message.context, concurrencyId: message.poolId };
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
      const ctx = { ...this.context, ...context, files: [spec] };
      const source = await bundle(spec.filepath);
      const events = await runPage(this.binary, source, { type, ctx }, {
        signal: this.controller.signal,
        timeout: this.timeout,
        url: this.url,
      });
      for (const [method, ...args] of events) {
        if (!["onQueued", "onCollected", "onTaskUpdate"].includes(method)) {
          throw new Error("Unexpected Snowkite test event");
        }
        await this.rpc[method](...args);
      }
    }
  }
}
