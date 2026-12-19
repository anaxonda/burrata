/** `confirmDialog()` replaces window.confirm: it resolves when the shared ConfirmHost dialog is answered. */
export type ConfirmRequest = { title: string; message: string; confirmLabel: string; cancelLabel: string; danger: boolean; resolve: (answer: boolean) => void };
export const confirmState = $state<{ current: ConfirmRequest | null }>({ current: null });
const waiting: ConfirmRequest[] = [];

export function confirmDialog(message: string, options: { title?: string; confirmLabel?: string; cancelLabel?: string; danger?: boolean } = {}): Promise<boolean> {
  return new Promise<boolean>(resolve => {
    const request: ConfirmRequest = { title: options.title ?? "Are you sure?", message, confirmLabel: options.confirmLabel ?? "OK", cancelLabel: options.cancelLabel ?? "Cancel", danger: options.danger ?? false, resolve };
    if (confirmState.current) waiting.push(request); else confirmState.current = request;
  });
}

export function answerConfirm(answer: boolean) {
  const request = confirmState.current;
  if (!request) return;
  confirmState.current = waiting.shift() ?? null;
  request.resolve(answer);
}
