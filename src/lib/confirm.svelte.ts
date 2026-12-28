/** `confirmDialog()` replaces window.confirm: it resolves when the shared ConfirmHost dialog is answered. */
/** A box to tick in the question; `set` hears every change. */
export type ConfirmCheck = { label: string; checked: boolean; set: (checked: boolean) => void };
export type ConfirmRequest = { title: string; message: string; confirmLabel: string; cancelLabel: string; danger: boolean; extra?: { label: string; run: () => void }; check?: ConfirmCheck; resolve: (answer: boolean) => void };
export const confirmState = $state<{ current: ConfirmRequest | null }>({ current: null });
const waiting: ConfirmRequest[] = [];

export function confirmDialog(message: string, options: { title?: string; confirmLabel?: string; cancelLabel?: string; danger?: boolean; /** A third button that runs `run` and closes the dialog without confirming (e.g. "Export first"). */ extra?: { label: string; run: () => void }; check?: ConfirmCheck } = {}): Promise<boolean> {
  return new Promise<boolean>(resolve => {
    const request: ConfirmRequest = { title: options.title ?? "Are you sure?", message, confirmLabel: options.confirmLabel ?? "OK", cancelLabel: options.cancelLabel ?? "Cancel", danger: options.danger ?? false, extra: options.extra, check: options.check, resolve };
    if (confirmState.current) waiting.push(request); else confirmState.current = request;
  });
}

export function answerConfirm(answer: boolean) {
  const request = confirmState.current;
  if (!request) return;
  confirmState.current = waiting.shift() ?? null;
  request.resolve(answer);
}
