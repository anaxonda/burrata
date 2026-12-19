/** Test helper: drive a SettingChoice (button that opens the shared menu) the way a user does. */
export async function pickChoice(control: HTMLButtonElement, optionText: string, settle: () => Promise<unknown> | void = async () => {}) {
  control.click(); await settle();
  const item = [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button !== control && button.textContent?.trim().startsWith(optionText));
  if (!item) throw new Error(`No choice "${optionText}"`);
  item.click(); await settle();
}
