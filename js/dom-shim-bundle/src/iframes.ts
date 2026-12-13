import type * as Idl from "@kitesurf/dom-shim/idl/types.generated.ts";
import type { decodeHtmlBytes } from "@kitesurf/dom-shim/html-encoding.ts";
import type { BootstrapContext } from "./globals.ts";

// Kitesurf's parser and iframe getters use private fields outside Web IDL.
type FrameDocument = Idl.Document & {
  _baseUrl: string;
  _characterSet: string;
};

type FrameElement = Idl.HTMLIFrameElement & {
  __ks_iframeContentDocument?: Idl.Document | null;
  __ks_iframeContentWindow?: Idl.HTMLIFrameElement["contentWindow"];
};

function sourceUrl(frame: Idl.HTMLIFrameElement): string {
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

export function installIframes({ global, core }: BootstrapContext, decodeHtml: typeof decodeHtmlBytes) {
  const document = global.document as { querySelectorAll(selector: string): Iterable<FrameElement> };
  const Parser = global.DOMParser as new () => {
    parseFromString(html: string, type: Idl.DOMParserSupportedType): FrameDocument;
  };
  const LoadEvent = global.Event as new (type: string) => Idl.Event;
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
