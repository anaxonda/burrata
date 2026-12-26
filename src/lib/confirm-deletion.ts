import { openModal } from "./modal-stack";
import type { DeletionConfirmation } from "./http-transport";

const humanize = (tool: string) => tool.replace(/_/g, " ");

/** The first line of text the server's preview offers, if it has one. */
function previewLine(preview: unknown): string {
  if (!preview || typeof preview !== "object") return "";
  const record = preview as Record<string, unknown>;
  for (const key of ["summary", "message", "description", "title", "name"]) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) return value.trim().slice(0, 300);
  }
  return "";
}

/** A plain confirmation dialog for the second step of a remote deletion. Resolves true only on an explicit "Delete". */
export function confirmDeletion(request: DeletionConfirmation, doc: Document = document): Promise<boolean> {
  return new Promise(resolve => {
    const dialog = doc.createElement("dialog");
    dialog.className = "confirm-deletion";
    dialog.setAttribute("aria-label", "Confirm deletion");
    dialog.style.cssText = "max-width:min(420px,calc(100vw - 32px));padding:16px;border:1px solid var(--line,#454a50);border-radius:12px;background:var(--surface,#17191c);color:var(--text,#eef5f0)";
    const title = doc.createElement("h2");
    title.textContent = "Delete?";
    title.style.cssText = "margin:0 0 8px;font-size:1.05rem";
    const body = doc.createElement("p");
    body.textContent = `This will run “${humanize(request.tool)}” on the Burrata you are connected to.`;
    const detail = previewLine(request.preview);
    const extra = doc.createElement("p");
    extra.textContent = detail;
    extra.style.cssText = "opacity:.8";
    const actions = doc.createElement("div");
    actions.style.cssText = "display:flex;gap:8px;justify-content:flex-end;margin-top:12px";
    const cancel = doc.createElement("button");
    cancel.type = "button";
    cancel.textContent = "Cancel";
    const confirm = doc.createElement("button");
    confirm.type = "button";
    confirm.textContent = "Delete";
    confirm.className = "destructive";
    const finish = (value: boolean) => { dialog.close(); dialog.remove(); resolve(value); };
    cancel.onclick = () => finish(false);
    confirm.onclick = () => finish(true);
    dialog.addEventListener("cancel", event => { event.preventDefault(); finish(false); });
    actions.append(cancel, confirm);
    dialog.append(title, body);
    if (detail) dialog.append(extra);
    dialog.append(actions);
    doc.body.append(dialog);
    openModal(dialog);
    cancel.focus();
  });
}
