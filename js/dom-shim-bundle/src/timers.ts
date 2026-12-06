// Ultra-thin JS timer registry backed by Rust's `TimerQueue` scheduler.
// JS only holds `id -> callback` closures; all clocks, ordering, clamping,
// and cancellation live in Rust (`crates/snowkite-v8/src/timers.rs`).

export interface HostTimerCore {
  scheduleTimer: (delayMs: number, repeat: boolean) => number;
  clearTimer: (id: number) => void;
}

export type InvokeTimerHook = (id: number, keepCallback: boolean) => void;

function toCallback(handler: unknown, args: unknown[]): (() => void) | null {
  if (typeof handler === "function") {
    const fn = handler as (...a: unknown[]) => void;
    return () => fn(...args);
  }
  if (handler === undefined || handler === null) {
    return null;
  }
  const code = String(handler);
  return () => {
    // eslint-disable-next-line @typescript-eslint/no-implied-eval
    new Function(code)();
  };
}

export function installTimers(
  target: Record<string, unknown>,
  core: HostTimerCore,
): InvokeTimerHook {
  const callbacks = new Map<number, () => void>();

  function schedule(handler: unknown, delay: unknown, args: unknown[], repeat: boolean): number {
    const fn = toCallback(handler, args);
    const id = core.scheduleTimer(Number(delay), repeat);
    if (fn) {
      callbacks.set(id, fn);
    } else {
      core.clearTimer(id);
    }
    return id;
  }

  function clear(id: unknown): void {
    const numericId = Number(id);
    if (Number.isFinite(numericId)) {
      callbacks.delete(numericId);
      core.clearTimer(numericId);
    }
  }

  const bindings: Record<string, unknown> = {
    setTimeout: (handler: unknown, delay?: unknown, ...args: unknown[]) =>
      schedule(handler, delay, args, false),
    clearTimeout: clear,
    setInterval: (handler: unknown, delay?: unknown, ...args: unknown[]) =>
      schedule(handler, delay, args, true),
    clearInterval: clear,
  };

  for (const [name, fn] of Object.entries(bindings)) {
    Object.defineProperty(target, name, {
      value: fn,
      configurable: true,
      writable: true,
      enumerable: true,
    });
  }

  const win = target.window;
  if (win && typeof win === "object" && win !== target) {
    const winObj = win as Record<string, unknown>;
    for (const [name, fn] of Object.entries(bindings)) {
      try {
        Object.defineProperty(winObj, name, {
          value: fn,
          configurable: true,
          writable: true,
          enumerable: true,
        });
      } catch {
        // Ignore non-configurable properties on window proxy.
      }
    }
  }

  return function invokeTimer(id: number, keepCallback: boolean): void {
    const fn = callbacks.get(id);
    if (!fn) {
      return;
    }
    if (!keepCallback) {
      callbacks.delete(id);
    }
    fn();
  };
}
