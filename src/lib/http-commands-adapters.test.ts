import { describe, expect, it } from "vitest";
import onePathDoc from "../../docs/one-path.md?raw";
import { COMMAND_TOOLS } from "./http-commands";

/** The adapted HTTP mappings and the reasons docs/one-path.md records for them. */
function recordedReasons(): Map<string, string> {
  const text = onePathDoc;
  const block = /<!-- adapter-reasons:begin -->([\s\S]*?)<!-- adapter-reasons:end -->/.exec(text)?.[1] ?? "";
  const found = new Map<string, string>();
  for (const line of block.split("\n")) {
    const cells = line.split("|").map((cell) => cell.trim());
    const name = /^`(\w+)`$/.exec(cells[1] ?? "")?.[1];
    if (name) found.set(name, cells[2] ?? "");
  }
  return found;
}

describe("one path: every adapted HTTP mapping has a recorded reason", () => {
  const adapted = Object.entries(COMMAND_TOOLS).filter(([, mapping]) => mapping.shape === "adapted").map(([name]) => name);
  const reasons = recordedReasons();

  it("lists a reason for each mapping that still reshapes its request", () => {
    expect(adapted.filter((name) => !reasons.has(name)), "adapted without a row in docs/one-path.md").toEqual([]);
  });

  it("keeps no reason for a mapping that is a pass-through now", () => {
    expect([...reasons.keys()].filter((name) => !adapted.includes(name)), "stale rows in docs/one-path.md").toEqual([]);
  });

  it("only uses the known reason codes", () => {
    const known = new Set(["NAMES", "KIND", "TRIM", "UNWRAP", "LIMIT", "PATHS", "CLIENT", "PROVIDERS", "CONSENT"]);
    expect([...reasons.entries()].filter(([, code]) => !known.has(code))).toEqual([]);
  });

  it("marks a mapping adapted only when it rewrites the request or the page it reads", () => {
    for (const [name, mapping] of Object.entries(COMMAND_TOOLS)) {
      if (mapping.shape === "exact") expect(mapping.args ?? mapping.result, `${name} is exact but rewrites`).toBeUndefined();
      if (mapping.shape === "result") expect(mapping.args, `${name} rewrites its request`).toBeUndefined();
      if (mapping.shape === "adapted") expect(mapping.args ?? mapping.result, `${name} is adapted but rewrites nothing`).toBeDefined();
    }
  });
});
