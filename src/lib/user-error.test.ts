import { expect, it } from "vitest";
import { humanMessage } from "./user-error";
it("strips machine error codes only", () => {
  expect(humanMessage("OPERATION_FAILED: Too quiet or too noisy — try again")).toBe("Too quiet or too noisy — try again");
  expect(humanMessage("Plain message")).toBe("Plain message");
  expect(humanMessage("NOTE: keep this")).toBe("NOTE: keep this");
  expect(humanMessage("PERMISSION_DENIED:")).toBe("PERMISSION_DENIED:");
});
