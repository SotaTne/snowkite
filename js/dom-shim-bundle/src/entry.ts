import "./web-globals.ts";
import { buildDocument } from "../../../vendor/dom-shim/src/index.ts";
import { registerBootstrapHook } from "./bootstrap.ts";

registerBootstrapHook(buildDocument as Parameters<typeof registerBootstrapHook>[0]);
