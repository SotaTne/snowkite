// Shared bootstrap context and global-property installer for Snowkite's Web API modules.

export interface InitialPageState {
  pageUrl: string;
  characterSet: string;
  initialCookieString?: string;
  initialLocalStorage?: ReadonlyArray<readonly [string, string]>;
  initialSessionStorage?: ReadonlyArray<readonly [string, string]>;
}

export type TextDecoderInput = BufferSource | SharedArrayBuffer;

export type DecodeText = (
  input: TextDecoderInput | undefined,
  options: Partial<TextDecoderDecodeOptions> | undefined,
  viewConstructor: Uint8ArrayConstructor,
) => string;

interface ComputedStyleProperty {
  name: string;
  value: string;
  computed?: string;
  unresolved?: string;
}

/** Private Rust host callbacks injected into `bootstrapDom` (never exposed on `globalThis`). */
export interface HostCore {
  scheduleTimer: (delayMs: number, repeat: boolean) => number;
  clearTimer: (id: number) => void;
  enqueueFetch: (
    url: string,
    method: string,
    headers: ReadonlyArray<readonly [string, string]>,
    body: string | Uint8Array | null,
  ) => number;
  consoleCall?: (kind: string, ...args: unknown[]) => void;
  matchMedia?: (query: string) => boolean;
  createTextDecoder: (label: string, fatal: boolean, ignoreBOM: boolean) => [string, DecodeText];
  percentEncodeAfterEncoding: (
    encoding: string,
    input: string,
    set: number,
    spaceAsPlus: boolean,
  ) => string;
  computedStyle: (id: number, pseudo?: string) => ComputedStyleProperty[] | null;
  computedStyleValue: (id: number, name: string) => string | null;
  getInlinePropertyValue: (css: string, name: string) => string;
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
