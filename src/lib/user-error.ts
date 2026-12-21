/** The human part of a tool failure: drops a leading machine code such as "OPERATION_FAILED: ". */
export function humanMessage(text: string): string {
  return text.replace(/^\s*[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+:\s*/, "").trim() || text;
}
