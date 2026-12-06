import type { EditingEngine } from "@kitesurf/dom-shim/editing/implementation.ts";

export function createEditingEngine(): EditingEngine {
  return {
    execCommand: () => false,
    queryCommandEnabled: () => false,
    queryCommandIndeterm: () => false,
    queryCommandState: () => false,
    queryCommandSupported: () => false,
    queryCommandValue: () => "",
  };
}
