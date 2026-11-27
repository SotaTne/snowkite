// Web Storage (`localStorage` / `sessionStorage`) implementation modeled after
// Kitesurf's `packages/page-script/src/web-storage.ts`, recording mutations so
// the native host can sync them back to `snowkite-state::WebStorage`.

import type { Storage as IdlStorage } from "../../../vendor/dom-shim/src/idl/types.generated.ts";

export type StorageKindName = "local" | "session";
export type StorageOpTuple =
  | [StorageKindName, "set", string, string]
  | [StorageKindName, "remove", string, ""]
  | [StorageKindName, "clear", "", ""];

interface StorageArea {
  get(key: string): string | null;
  set(key: string, value: string): void;
  remove(key: string): void;
  clear(): void;
  keys(): string[];
}

const areas = new WeakMap<object, StorageArea>();

function areaOf(self: unknown): StorageArea {
  const area = typeof self === "object" && self !== null ? areas.get(self) : undefined;
  if (!area) throw new TypeError("Illegal invocation");
  return area;
}

function requireArgs(method: string, needed: number, present: number): void {
  if (present >= needed) return;
  throw new TypeError(
    `Failed to execute '${method}' on 'Storage': ${needed} argument${needed > 1 ? "s" : ""} ` +
      `required, but only ${present} present.`,
  );
}

export class Storage implements IdlStorage {
  constructor() {
    throw new TypeError("Illegal constructor");
  }
  get length(): number {
    return areaOf(this).keys().length;
  }
  key(index: unknown): string | null {
    requireArgs("key", 1, arguments.length);
    const keys = areaOf(this).keys();
    return keys[Number(index) >>> 0] ?? null;
  }
  getItem(key: unknown): string | null {
    requireArgs("getItem", 1, arguments.length);
    return areaOf(this).get(String(key));
  }
  setItem(key: unknown, value: unknown): void {
    requireArgs("setItem", 2, arguments.length);
    areaOf(this).set(String(key), String(value));
  }
  removeItem(key: unknown): void {
    requireArgs("removeItem", 1, arguments.length);
    areaOf(this).remove(String(key));
  }
  clear(): void {
    areaOf(this).clear();
  }
}

for (const name of ["length", "key", "getItem", "setItem", "removeItem", "clear"]) {
  const desc = Object.getOwnPropertyDescriptor(Storage.prototype, name);
  if (desc) {
    Object.defineProperty(Storage.prototype, name, { ...desc, enumerable: true });
  }
}
Object.defineProperty(Storage.prototype, Symbol.toStringTag, {
  value: "Storage",
  configurable: true,
});

function createTrackedArea(
  kind: StorageKindName,
  initial: ReadonlyArray<readonly [string, string]> | undefined,
  log: StorageOpTuple[],
): StorageArea {
  const map = new Map<string, string>();
  if (initial) {
    for (const [k, v] of initial) {
      map.set(String(k), String(v));
    }
  }
  return {
    get: (key) => map.get(key) ?? null,
    set: (key, value) => {
      map.set(key, value);
      log.push([kind, "set", key, value]);
    },
    remove: (key) => {
      if (map.delete(key)) {
        log.push([kind, "remove", key, ""]);
      }
    },
    clear: () => {
      if (map.size > 0) {
        map.clear();
        log.push([kind, "clear", "", ""]);
      }
    },
    keys: () => Array.from(map.keys()),
  };
}

function createStorageObject(area: StorageArea): Storage {
  const target = Object.create(Storage.prototype) as Storage;
  areas.set(target, area);
  const proxy = new Proxy(target, {
    get(t, prop, receiver) {
      if (typeof prop === "string" && !(prop in Storage.prototype)) {
        const v = area.get(prop);
        return v === null ? undefined : v;
      }
      const val = Reflect.get(t, prop, receiver);
      return typeof val === "function" ? val.bind(t) : val;
    },
    set(t, prop, value) {
      if (typeof prop === "string" && !(prop in Storage.prototype)) {
        area.set(prop, String(value));
        return true;
      }
      return Reflect.set(t, prop, value);
    },
    deleteProperty(t, prop) {
      if (typeof prop === "string" && !(prop in Storage.prototype)) {
        area.remove(prop);
        return true;
      }
      return Reflect.deleteProperty(t, prop);
    },
    has(t, prop) {
      if (typeof prop === "string" && area.get(prop) !== null) return true;
      return Reflect.has(t, prop);
    },
    ownKeys() {
      return area.keys();
    },
    getOwnPropertyDescriptor(_t, prop) {
      if (typeof prop === "string") {
        const v = area.get(prop);
        if (v !== null) {
          return { value: v, writable: true, enumerable: true, configurable: true };
        }
      }
      return undefined;
    },
  });
  areas.set(proxy, area);
  return proxy;
}

export function installWebStorage(
  g: Record<string, unknown>,
  initialLocal: ReadonlyArray<readonly [string, string]> | undefined,
  initialSession: ReadonlyArray<readonly [string, string]> | undefined,
): () => StorageOpTuple[] {
  const ops: StorageOpTuple[] = [];
  const localStorage = createStorageObject(createTrackedArea("local", initialLocal, ops));
  const sessionStorage = createStorageObject(createTrackedArea("session", initialSession, ops));

  Object.defineProperty(g, "Storage", {
    value: Storage,
    configurable: true,
    writable: true,
    enumerable: false,
  });
  Object.defineProperty(g, "localStorage", {
    value: localStorage,
    configurable: true,
    writable: true,
    enumerable: true,
  });
  Object.defineProperty(g, "sessionStorage", {
    value: sessionStorage,
    configurable: true,
    writable: true,
    enumerable: true,
  });

  return () => {
    if (ops.length === 0) return [];
    return ops.splice(0, ops.length);
  };
}
