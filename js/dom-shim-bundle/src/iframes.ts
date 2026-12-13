import type { BootstrapContext } from "./globals.ts";

type DecodeHtml = (bytes: Uint8Array, contentType: string) => { html: string; charset: string };

interface FrameDocument {
  _baseUrl: string;
  _characterSet: string;
}

interface FrameElement {
  readonly baseURI: string;
  readonly isConnected: boolean;
  getAttribute(name: string): string | null;
  dispatchEvent(event: Event): boolean;
  __ks_iframeContentDocument?: FrameDocument;
  __ks_iframeContentWindow?: object;
}

function sourceUrl(frame: FrameElement): string {
  const src = frame.getAttribute("src")?.trim();
  if (!src || frame.getAttribute("srcdoc") !== null || frame.getAttribute("sandbox") !== null) {
    return "";
  }
  try {
    return new URL(src, frame.baseURI).href;
  } catch {
    return "";
  }
}

export function installIframes({ global, core }: BootstrapContext, decodeHtml: DecodeHtml) {
  const document = global.document as { querySelectorAll(selector: string): Iterable<FrameElement> };
  const Parser = global.DOMParser as new () => {
    parseFromString(html: string, type: "text/html"): FrameDocument;
  };
  const LoadEvent = global.Event as typeof Event;
  const frames = Array.from(document.querySelectorAll("iframe[src]"), (element) => ({
    element,
    url: sourceUrl(element),
  }));

  return {
    staticIframeUrls(): string[] {
      return frames.map(({ element, url }) =>
        element.isConnected && sourceUrl(element) === url ? url : ""
      );
    },

    installIframeContent(index: number, url: string, contentType: string, bytes: Uint8Array): void {
      const frame = frames[index];
      if (!frame || !frame.element.isConnected || sourceUrl(frame.element) !== frame.url) return;

      // Kitesurf exposes a DOMParser document through the iframe's existing getters.
      const { html, charset } = decodeHtml(bytes, contentType);
      const child = new Parser().parseFromString(html, "text/html");
      child._baseUrl = url;
      child._characterSet = core.textEncodingName(charset) ?? charset;
      const contentWindow = { document: child, location: new URL(url) };
      Object.defineProperty(child, "defaultView", { value: contentWindow, configurable: true });
      frame.element.__ks_iframeContentDocument = child;
      frame.element.__ks_iframeContentWindow = contentWindow;
      frame.element.dispatchEvent(new LoadEvent("load"));
    },
  };
}
