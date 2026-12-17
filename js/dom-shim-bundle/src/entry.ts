import "./text-encoder.ts";
import "./web-globals.ts";
import "./text-decoder.ts";
import { buildDocument, decodeHtmlBytes } from "../../../vendor/dom-shim/src/index.ts";
import { createInitHooks } from "./bootstrap.ts";
import { registerInitHooks } from "./hooks.ts";

registerInitHooks(createInitHooks(
  (core, initialPageState) => buildDocument(core as never, {
    pageUrl: initialPageState.pageUrl,
    characterSet: initialPageState.characterSet,
    encodingName: (label) => core.textEncodingName(label) ?? undefined,
    percentEncodeAfterEncoding: core.percentEncodeAfterEncoding,
    initialCookieString: initialPageState.initialCookieString ?? "",
    getComputedStyleForAuthId: (id, pseudo) =>
      core.computedStyle(id, pseudo)?.filter(({ name }) => name !== "page-orientation") ?? null,
    getComputedStyleValueForAuthId: (id, name) =>
      name === "page-orientation" ? null : core.computedStyleValue(id, name),
    getInlinePropertyValue: core.getInlinePropertyValue,
  }),
  decodeHtmlBytes,
));
