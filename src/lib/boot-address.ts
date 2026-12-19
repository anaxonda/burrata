/** The address the page was opened with (reload, pasted link): read once at load, before the app writes any address of its own. */
let address = typeof location !== "undefined" ? location.hash : "";
export function takeBootAddress(): string {
  const taken = address;
  address = "";
  return taken;
}
