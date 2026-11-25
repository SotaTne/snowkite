import type { EditingEngine } from "../../../vendor/dom-shim/src/editing/implementation.ts";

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
