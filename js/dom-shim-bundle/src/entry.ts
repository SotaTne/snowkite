import "./web-globals.ts";
import { buildDocument } from "@kitesurf/dom-shim/index.ts";
import { registerBootstrapHook } from "./bootstrap.ts";

registerBootstrapHook(buildDocument as Parameters<typeof registerBootstrapHook>[0]);
