import { plainToolError } from "./tool-errors";
/**
 * Guest refusals. The host decides which views a guest may read; the page hides what is refused, and
 * anything that still slips through must not surface as a raw "WebCallError: ..." toast.
 */
/** A background read the host refused: shown nowhere. */
export const NOT_SHARED_BACKGROUND = "Not shared by the host";
/** A user-initiated action the host refused. */
export const NOT_SHARED_ACTION = "The host has not shared that with you.";

const READ_TOOL = /^(list_|get_|ui_list_|count_|browse_|search_|query_|library_|local_|catalog_|lookup_|poll_)/;

export function isReadTool(tool: string): boolean {
  return READ_TOOL.test(tool);
}

/** The text a guest sees for a refusal, by whether the call was a read the page made on its own. */
export function notSharedMessage(tool: string): string {
  return isReadTool(tool) ? NOT_SHARED_BACKGROUND : NOT_SHARED_ACTION;
}

/** A failure to show to people: no "WebCallError:" / "Error:" class prefix, ever. */
export function cleanErrorText(text: string): string {
  // The Android shell's Java side failed: the exception text means nothing to the person.
  if (/Java exception was thrown/i.test(text)) return "Android could not do that. Restart Burrata and try again.";
  return plainToolError(text.replace(/(^|\s)(?:(?:Web[A-Za-z]*Error|TypeError|Error)\s*:\s*)+/g, "$1").trim());
}

/** True when the message is a silent background refusal and should not be toasted. */
export function isSilentRefusal(text: string): boolean {
  return cleanErrorText(text) === NOT_SHARED_BACKGROUND;
}
