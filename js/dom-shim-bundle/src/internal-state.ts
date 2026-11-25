export const DEFAULT_VIEWPORT_WIDTH_PX = 1280;
export const DEFAULT_VIEWPORT_HEIGHT_PX = 720;

export type UpstreamSender = (message: unknown) => void;

export interface IframePost {
  body: string;
  contentType: string;
}

export interface BundleDiag {
  entered: boolean;
  exited: boolean;
  bodyChars: number;
  entryDom: unknown;
  exitDom: unknown;
}

export interface KitesurfInternalState {
  mutationSeq: number;
  attrSeq: number;
  childSeq: number;
  treeSeq: number;
  lastMutationAt: number;
  paintNeutralSeq: number;
  damageNodes: Set<number>;
  layoutDirtySinceRecord: boolean;
  pendingCanvasPushes: Set<() => void>;
  lastRecordSeq: number;
  styleSheetsDirty: boolean;
  documentReopened: boolean;
  setCurrentScript:
    | ((
        src: string | null | undefined,
        domIndex?: number,
        bodyKey?: string,
        rawSrc?: string,
      ) => void)
    | null;
  currentScriptSrc: string | undefined;
  currentScriptRawSrc?: string | undefined;
  currentScriptDomIndex?: number | undefined;
  currentScriptBodyKey?: string | undefined;
  endClassicScript: (() => Promise<void>) | null;
  pushException:
    | ((err: unknown, opts: { scriptId: string; url: string; text?: string }) => void)
    | null;
  parserScriptLifecycle:
    | ((domIndex: number, rawSrc: string, src: string, ok: boolean) => Promise<void>)
    | null;
  bundleDiag: BundleDiag | null;
  afterIframeInsert: ((iframeEl: unknown) => void) | null;
  afterIframeRemove: ((iframeEl: unknown) => void) | null;
  afterScriptInsert: ((info: unknown) => void) | null;
  afterIframeSrcChange: ((iframeEl: unknown) => void) | null;
  navigateIframe: ((iframeEl: unknown, url: string, post?: IframePost) => void) | null;
  markNative: ((fn: unknown, name: string) => void) | null;
  markRenamed: ((fn: unknown, internal: string, name: string) => void) | null;
  viewportW: number;
  viewportH: number;
  dispatchingUserEvent: boolean;
  pendingSubmitNav: {
    url: string;
    postData?: string;
    postContentType?: string;
  } | null;
  frameContext: { parentOrigin: string } | null;
}

export type KitesurfInternals = Record<string, unknown>;

export function createInternalState(): KitesurfInternalState {
  const state: KitesurfInternalState = {
    mutationSeq: 0,
    attrSeq: 0,
    childSeq: 0,
    treeSeq: 0,
    lastMutationAt: 0,
    paintNeutralSeq: 0,
    damageNodes: new Set<number>(),
    layoutDirtySinceRecord: false,
    pendingCanvasPushes: new Set(),
    lastRecordSeq: -1,
    styleSheetsDirty: false,
    documentReopened: false,
    setCurrentScript: null,
    currentScriptSrc: undefined,
    endClassicScript: null,
    pushException: null,
    parserScriptLifecycle: null,
    bundleDiag: null,
    afterIframeInsert: null,
    afterIframeRemove: null,
    afterScriptInsert: null,
    afterIframeSrcChange: null,
    navigateIframe: null,
    markNative: null,
    markRenamed: null,
    viewportW: DEFAULT_VIEWPORT_WIDTH_PX,
    viewportH: DEFAULT_VIEWPORT_HEIGHT_PX,
    dispatchingUserEvent: false,
    pendingSubmitNav: null,
    frameContext: null,
  };
  return Object.setPrototypeOf(state, null) as KitesurfInternalState;
}

let upstreamSender: UpstreamSender | null = null;

export function sendUpstreamEvent(message: unknown): void {
  if (!upstreamSender) return;
  try {
    upstreamSender(message);
  } catch {
    // Ignore sender errors during teardown.
  }
}

export function registerUpstreamSender(sender: UpstreamSender): void {
  upstreamSender = sender;
}

export function clearUpstreamSender(): void {
  upstreamSender = null;
}

const _state: KitesurfInternalState = createInternalState();
const ksInternals: KitesurfInternals = Object.create(null) as KitesurfInternals;

if (!Object.prototype.hasOwnProperty.call(globalThis, Symbol.for("kitesurf.internals"))) {
  Object.defineProperty(globalThis, Symbol.for("kitesurf.internals"), {
    value: ksInternals,
  });
}

export function getInternals(): KitesurfInternals {
  return ksInternals;
}

export function getInternalState(): KitesurfInternalState {
  return _state;
}

export function takeDocumentReopened(): boolean {
  const v = _state.documentReopened;
  _state.documentReopened = false;
  return v;
}
