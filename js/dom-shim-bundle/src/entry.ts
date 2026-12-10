import "./web-globals.ts";
import "./text-decoder.ts";
import { buildDocument } from "../../../vendor/dom-shim/src/index.ts";
import { registerBootstrapHook } from "./bootstrap.ts";

registerBootstrapHook((core, initialPageState) =>
  buildDocument(core as never, {
    pageUrl: initialPageState.pageUrl,
    initialCookieString: initialPageState.initialCookieString ?? "",
    getComputedStyleForAuthId: (id, pseudo) =>
      core.computedStyle(id, pseudo)?.filter(({ name }) => name !== "page-orientation") ?? null,
    getComputedStyleValueForAuthId: (id, name) =>
      name === "page-orientation" ? null : core.computedStyleValue(id, name),
    getInlinePropertyValue: core.getInlinePropertyValue,
  }),
);
