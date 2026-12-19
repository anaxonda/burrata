import { describe, expect, it, vi } from "vitest";
import { handleSideButton } from "./side-buttons";

const run = (button: number, type: string, layer = false) => {
  const actions = { closeLayer: vi.fn(() => layer), back: vi.fn(), forward: vi.fn(), layerOpen: () => layer };
  const preventDefault = vi.fn();
  handleSideButton({ button, type, preventDefault }, actions);
  return { actions, preventDefault };
};

describe("mouse side buttons", () => {
  it("button 3 goes back and button 4 goes forward on mouseup", () => {
    expect(run(3, "mouseup").actions.back).toHaveBeenCalledTimes(1);
    expect(run(4, "mouseup").actions.forward).toHaveBeenCalledTimes(1);
  });
  it("blocks the browser's own navigation on every phase but acts once", () => {
    for (const type of ["mousedown", "auxclick"]) {
      const { actions, preventDefault } = run(3, type);
      expect(preventDefault).toHaveBeenCalled();
      expect(actions.back).not.toHaveBeenCalled();
    }
  });
  it("back closes an open dialog or sheet instead of moving the page; forward waits", () => {
    const back = run(3, "mouseup", true);
    expect(back.actions.back).not.toHaveBeenCalled();
    expect(back.actions.closeLayer).toHaveBeenCalled();
    expect(run(4, "mouseup", true).actions.forward).not.toHaveBeenCalled();
  });
  it("ignores other buttons", () => {
    const { actions, preventDefault } = run(0, "mouseup");
    expect(preventDefault).not.toHaveBeenCalled();
    expect(actions.back).not.toHaveBeenCalled();
  });
});
