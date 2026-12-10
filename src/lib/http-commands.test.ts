import commands from "../../crates/burrata-service/data/commands.json";
import { describe, expect, it } from "vitest";
import { COMMAND_TOOLS, CORE_COMMANDS, missingCoreCommands, supportsOnWeb } from "./http-commands";

const registry = new Set((commands as { name: string }[]).map((entry) => entry.name));

describe("command to tool table", () => {
  it("only maps to tools that exist in the daemon registry", () => {
    const unknown = Object.entries(COMMAND_TOOLS).filter(([, mapping]) => !registry.has(mapping.tool));
    expect(unknown).toEqual([]);
  });

  it("reports the core-subset commands that still lack a registry tool", () => {
    const missing = missingCoreCommands();
    // The list is the U1 deliverable; it is written into step-u-plan.md.
    console.info(`core commands without a registry tool (${missing.length}/${CORE_COMMANDS.length}): ${missing.join(", ")}`);
    expect(missing.every((command) => !supportsOnWeb(command))).toBe(true);
    expect(new Set(CORE_COMMANDS).size).toBe(CORE_COMMANDS.length);
    // Playback snapshot and command have no registry equivalent yet (U4).
    expect(missing).toContain("get_playback_snapshot");
  });

  it("never maps prototype keys", () => {
    expect(supportsOnWeb("constructor")).toBe(false);
    expect(supportsOnWeb("__proto__")).toBe(false);
  });
});
