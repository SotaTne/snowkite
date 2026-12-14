// Shared bootstrap context and global-property installer for Snowkite's Web API modules.

import type { TextDecoder as WorkerdTextDecoder } from "@cloudflare/workers-types";

type TextDecoderArgs = Parameters<WorkerdTextDecoder["decode"]>;
export type TextDecoderInput = TextDecoderArgs[0] | SharedArrayBuffer;
export type TextDecodeOptions = Partial<NonNullable<TextDecoderArgs[1]>>;

export interface InitialPageState {
  pageUrl: string;
  characterSet: string;
  initialCookieString?: string;
  initialLocalStorage?: ReadonlyArray<readonly [string, string]>;
  initialSessionStorage?: ReadonlyArray<readonly [string, string]>;
}

interface ComputedStyleProperty {
  name: string;
  value: string;
  computed?: string;
  unresolved?: string;
}

/** Private Rust host callbacks injected into `initializePage` (never exposed on `globalThis`). */
export interface HostCore {
  scheduleTimer: (delayMs: number, repeat: boolean) => number;
  clearTimer: (id: number) => void;
  enqueueFetch: (
    url: string,
    method: string,
    headers: ReadonlyArray<readonly [string, string]>,
    body: string | Uint8Array | null,
    iframe: boolean,
  ) => number;
  consoleCall?: (kind: string, ...args: unknown[]) => void;
  matchMedia?: (query: string) => boolean;
  computedStyle: (id: number, pseudo?: string) => ComputedStyleProperty[] | null;
  computedStyleValue: (id: number, name: string) => string | null;
  getInlinePropertyValue: (css: string, name: string) => string;
  percentEncodeAfterEncoding: (
    encoding: string,
    input: string,
    set: number,
    spaceAsPlus: boolean,
  ) => string;
  textEncodingName(label: string): string | null;
  decodeText(
    owner: object,
    id: number,
    encoding: string,
    fatal: boolean,
    ignoreBOM: boolean,
    input: TextDecoderInput,
    options: TextDecodeOptions | undefined,
    viewConstructor: Uint8ArrayConstructor,
  ): string;
  [key: string]: unknown;
}

/** Unified context passed to every `install*` Web API extension during isolate boot. */
export interface BootstrapContext {
  global: Record<string, unknown>;
  core: HostCore;
  initialPageState: InitialPageState;
}

export interface DefineGlobalsOptions {
  enumerable?: boolean | ((key: string) => boolean);
  /** Also mirror onto `global.window` when it is a distinct object (default: true). */
  mirrorWindow?: boolean;
}

/**
 * Define Web API properties onto `global` (and `global.window` if distinct),
 * skipping any non-configurable built-ins without throwing.
 */
export function defineGlobals(
  global: Record<string, unknown>,
  entries: Record<string, unknown>,
  options: DefineGlobalsOptions = {},
): void {
  const { enumerable = true, mirrorWindow = true } = options;
  const targets: Record<string, unknown>[] = [global];

  if (mirrorWindow) {
    const win = global.window;
    if (win && typeof win === "object" && win !== global) {
      targets.push(win as Record<string, unknown>);
    }
  }

  for (const target of targets) {
    for (const [key, value] of Object.entries(entries)) {
      const isEnumerable = typeof enumerable === "function" ? enumerable(key) : enumerable;
      try {
        Object.defineProperty(target, key, {
          value,
          configurable: true,
          writable: true,
          enumerable: isEnumerable,
        });
      } catch {
        // Skip non-configurable built-in globals or proxy traps.
      }
    }
  }
}
