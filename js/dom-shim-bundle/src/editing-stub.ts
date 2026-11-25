export interface EditingEngine {
  execCommand(command: string, showUi: boolean, value: string): boolean;
  queryCommandEnabled(command: string): boolean;
  queryCommandIndeterm(command: string): boolean;
  queryCommandState(command: string): boolean;
  queryCommandSupported(command: string): boolean;
  queryCommandValue(command: string): string;
}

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
