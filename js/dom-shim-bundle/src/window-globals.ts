// Standard Window-level globals (`self`, `location`, `navigator`, `atob`/`btoa`, `console`)
// installed during per-isolate bootstrap via `BootstrapContext`.

import { defineGlobals, type BootstrapContext } from "./globals.ts";

const B64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_LOOKUP = new Int16Array(128).fill(-1);
for (let i = 0; i < B64_ALPHABET.length; i++) {
  B64_LOOKUP[B64_ALPHABET.charCodeAt(i)] = i;
}

const DEFAULT_USER_AGENT =
  "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/130.0.0.0 Safari/537.36 Snowkite/0.1";

function createInvalidCharError(global: Record<string, unknown>, msg: string): Error {
  const DomExceptionCtor = global.DOMException as
    | (new (message?: string, name?: string) => Error)
    | undefined;
  if (typeof DomExceptionCtor === "function") {
    return new DomExceptionCtor(msg, "InvalidCharacterError");
  }
  const err = new Error(msg);
  err.name = "InvalidCharacterError";
  return err;
}

function createBtoa(global: Record<string, unknown>): (data: string) => string {
  return function btoa(input: string): string {
    const str = String(input);
    let out = "";
    for (let i = 0; i < str.length; i += 3) {
      const c0 = str.charCodeAt(i);
      const has1 = i + 1 < str.length;
      const has2 = i + 2 < str.length;
      const c1 = has1 ? str.charCodeAt(i + 1) : 0;
      const c2 = has2 ? str.charCodeAt(i + 2) : 0;
      if (c0 > 0xff || c1 > 0xff || c2 > 0xff) {
        throw createInvalidCharError(
          global,
          "The string to be encoded contains characters outside of the Latin1 range.",
        );
      }
      const triple = (c0 << 16) | (c1 << 8) | c2;
      out += B64_ALPHABET[(triple >> 18) & 0x3f];
      out += B64_ALPHABET[(triple >> 12) & 0x3f];
      out += has1 ? B64_ALPHABET[(triple >> 6) & 0x3f] : "=";
      out += has2 ? B64_ALPHABET[triple & 0x3f] : "=";
    }
    return out;
  };
}

function createAtob(global: Record<string, unknown>): (data: string) => string {
  return function atob(input: string): string {
    // WHATWG forgiving-base64: strip ASCII whitespace (\t, \n, \f, \r, space).
    let cleaned = String(input).replace(/[\t\n\f\r ]+/g, "");
    if (cleaned.length % 4 === 0) {
      cleaned = cleaned.replace(/==?$/, "");
    }
    if (cleaned.length % 4 === 1) {
      throw createInvalidCharError(global, "The string to be decoded is not correctly encoded.");
    }

    let out = "";
    let buffer = 0;
    let bits = 0;
    for (let i = 0; i < cleaned.length; i++) {
      const code = cleaned.charCodeAt(i);
      const val = code < 128 ? B64_LOOKUP[code] : -1;
      if (val < 0) {
        throw createInvalidCharError(global, "The string to be decoded is not correctly encoded.");
      }
      buffer = (buffer << 6) | val;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out += String.fromCharCode((buffer >> bits) & 0xff);
      }
    }
    return out;
  };
}

function createLocation(pageUrl: string): Record<string, unknown> {
  let currentUrl: URL;
  try {
    currentUrl = new URL(pageUrl || "about:blank");
  } catch {
    currentUrl = new URL("about:blank");
  }

  const location: Record<string, unknown> = {
    get href() {
      return currentUrl.href;
    },
    set href(next: string) {
      try {
        currentUrl = new URL(String(next), currentUrl.href);
      } catch {
        // Ignore malformed assignments in static shim mode.
      }
    },
    get origin() {
      return currentUrl.origin;
    },
    get protocol() {
      return currentUrl.protocol;
    },
    get host() {
      return currentUrl.host;
    },
    get hostname() {
      return currentUrl.hostname;
    },
    get port() {
      return currentUrl.port;
    },
    get pathname() {
      return currentUrl.pathname;
    },
    get search() {
      return currentUrl.search;
    },
    get hash() {
      return currentUrl.hash;
    },
    set hash(value: string) {
      const s = String(value);
      currentUrl.hash = s.startsWith("#") || s === "" ? s : `#${s}`;
    },
    assign(url: string) {
      location.href = url;
    },
    replace(url: string) {
      location.href = url;
    },
    reload() {},
    toString() {
      return currentUrl.href;
    },
  };

  return location;
}

function createNavigator(): Record<string, unknown> {
  return {
    userAgent: DEFAULT_USER_AGENT,
    webdriver: true,
    language: "en-US",
    languages: Object.freeze(["en-US", "en"]),
    platform: "Linux x86_64",
    vendor: "Snowkite",
    cookieEnabled: true,
    onLine: true,
    hardwareConcurrency: 4,
  };
}

function createConsole(core: BootstrapContext["core"]): Record<string, unknown> {
  const forward =
    (kind: string) =>
    (...args: unknown[]) => {
      core.consoleCall?.(kind, ...args);
    };
  return {
    log: forward("log"),
    info: forward("info"),
    warn: forward("warn"),
    error: forward("error"),
    debug: forward("debug"),
    trace: forward("trace"),
    assert: (condition?: unknown, ...args: unknown[]) => {
      if (!condition) {
        core.consoleCall?.("assert", ...args);
      }
    },
    dir: forward("dir"),
    table: forward("table"),
    time: forward("time"),
    timeEnd: forward("timeEnd"),
    clear: forward("clear"),
    count: forward("count"),
    group: forward("group"),
    groupEnd: forward("groupEnd"),
  };
}

export function installWindowGlobals(ctx: BootstrapContext): void {
  const { global, core, initialPageState } = ctx;
  const doc = global.document as Record<string, unknown> | undefined;
  const win = global.window as Record<string, unknown> | undefined;
  const existingDocLocation =
    doc && typeof doc.location === "object" && doc.location !== null ? doc.location : null;
  const location = existingDocLocation ?? createLocation(initialPageState.pageUrl);
  const navigator = createNavigator();

  const entries: Record<string, unknown> = {
    self: global,
    top: global,
    parent: global,
    frames: global,
    location,
    navigator,
    console: createConsole(core),
    atob: createAtob(global),
    btoa: createBtoa(global),
  };
  if (typeof win?.getComputedStyle === "function") {
    entries.getComputedStyle = win.getComputedStyle;
  }

  defineGlobals(global, entries, {
    enumerable: (key) => key === "self" || key === "location" || key === "navigator",
  });

  if (win && typeof win === "object" && win !== global) {
    const eventTargetEntries: Record<string, unknown> = {};
    for (const method of ["addEventListener", "removeEventListener", "dispatchEvent"] as const) {
      const fn = win[method];
      if (typeof fn === "function") {
        eventTargetEntries[method] = fn.bind(win);
      }
    }
    if (Object.keys(eventTargetEntries).length > 0) {
      defineGlobals(global, eventTargetEntries, {
        enumerable: false,
        mirrorWindow: false,
      });
    }
  }

  if (!existingDocLocation && doc && typeof doc === "object") {
    try {
      Object.defineProperty(doc, "location", {
        value: location,
        configurable: true,
        writable: true,
        enumerable: true,
      });
    } catch {
      // Ignore if document.location is already non-configurable.
    }
  }
}
