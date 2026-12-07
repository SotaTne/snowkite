import type { BootstrapContext } from "./globals.ts";

interface DomNodeLike {
  firstChild: DomNodeLike | null;
  removeChild: (child: DomNodeLike) => void;
  innerHTML: string;
  textContent: string | null;
  getAttribute?: (name: string) => string | null;
}

interface DocumentLike {
  documentElement?: DomNodeLike | null;
  head?: DomNodeLike | null;
  body?: DomNodeLike | null;
  open?: (...args: unknown[]) => unknown;
  write?: (...args: unknown[]) => void;
  writeln?: (...args: unknown[]) => void;
  close?: () => void;
  querySelectorAll?: (selector: string) => ArrayLike<DomNodeLike>;
  dispatchEvent?: (event: unknown) => boolean;
}

function clearChildren(node: DomNodeLike | null | undefined): void {
  if (!node) return;
  while (node.firstChild) {
    node.removeChild(node.firstChild);
  }
}

function isClassicScriptType(typeAttr: string | null | undefined): boolean {
  if (!typeAttr) return true;
  const normalized = typeAttr.trim().toLowerCase();
  return (
    normalized === "" ||
    normalized === "text/javascript" ||
    normalized === "application/javascript" ||
    normalized === "text/ecmascript" ||
    normalized === "application/ecmascript"
  );
}

function runInlineScripts(doc: DocumentLike): void {
  if (typeof doc.querySelectorAll !== "function") return;
  const scripts = doc.querySelectorAll("script");
  for (let i = 0; i < scripts.length; i++) {
    const script = scripts[i];
    if (!script) continue;
    const hasSrc = script.getAttribute?.("src") != null;
    const scriptType = script.getAttribute?.("type");
    if (hasSrc || !isClassicScriptType(scriptType)) continue;
    const code = script.textContent ?? "";
    if (!code) continue;
    try {
      (0, eval)(code);
    } catch {
      // Match browser behavior where script errors do not abort document.close().
    }
  }
}

export interface DocumentLifecycleHooks {
  drainLifecycleEvents: () => string[];
}

export function installDocumentWrite(ctx: BootstrapContext): DocumentLifecycleHooks {
  const { global } = ctx;
  const doc = global.document as DocumentLike | undefined;
  const lifecycleEvents: string[] = [];

  if (!doc || typeof doc !== "object") {
    return { drainLifecycleEvents: () => [] };
  }

  const origOpen = typeof doc.open === "function" ? doc.open : null;
  const origWrite = typeof doc.write === "function" ? doc.write : null;
  const origWriteln = typeof doc.writeln === "function" ? doc.writeln : null;
  const origClose = typeof doc.close === "function" ? doc.close : null;

  let isOpen = false;
  let chunks: string[] = [];

  doc.open = function open(...args: unknown[]) {
    isOpen = true;
    chunks = [];
    clearChildren(doc.head);
    clearChildren(doc.body);
    if (origOpen) {
      origOpen.apply(this, args);
    }
    return this;
  };

  doc.write = function write(...args: unknown[]) {
    const markup = args.map((arg) => String(arg ?? "")).join("");
    if (isOpen) {
      if (markup) chunks.push(markup);
      return;
    }
    origWrite?.apply(this, args);
  };

  doc.writeln = function writeln(...args: unknown[]) {
    const line = `${args.map((arg) => String(arg ?? "")).join("")}\n`;
    if (isOpen) {
      chunks.push(line);
      return;
    }
    if (origWriteln) {
      origWriteln.apply(this, args);
    } else {
      origWrite?.call(this, line);
    }
  };

  doc.close = function close() {
    if (!isOpen) {
      origClose?.apply(this);
      return;
    }
    isOpen = false;
    const fullHtml = chunks.join("");
    chunks = [];

    if (fullHtml) {
      if (/<(?:html|head|body)\b/i.test(fullHtml) && doc.documentElement) {
        doc.documentElement.innerHTML = fullHtml;
      } else if (doc.body) {
        doc.body.innerHTML = fullHtml;
      } else if (doc.documentElement) {
        doc.documentElement.innerHTML = fullHtml;
      }
      runInlineScripts(doc);
    }

    origClose?.apply(this);

    const EventCtor = global.Event as
      | (new (type: string, init?: { bubbles?: boolean }) => unknown)
      | undefined;
    if (typeof EventCtor === "function") {
      try {
        doc.dispatchEvent?.(new EventCtor("DOMContentLoaded", { bubbles: true }));
      } catch {}
      try {
        const dispatchWin = global.dispatchEvent as ((event: unknown) => boolean) | undefined;
        dispatchWin?.(new EventCtor("load"));
      } catch {}
    }

    lifecycleEvents.push("DOMContentLoaded", "load");
  };

  return {
    drainLifecycleEvents: () =>
      lifecycleEvents.length === 0 ? [] : lifecycleEvents.splice(0, lifecycleEvents.length),
  };
}
