import { describe, expect, it } from "vitest";
import shapes from "../../crates/burrata-service/data/result-shapes.json";
import { COMMAND_TOOLS } from "./http-commands";

// The ledger of list results that are not {items, total, hasMore} is the one table of wrapper names.
// A web adapter that unwraps such a tool must read the key the ledger records.
describe("result shapes", () => {
  const legacy = shapes.legacy as Record<string, string>;
  const unwrappers = Object.entries(COMMAND_TOOLS).filter(
    ([, mapping]) => mapping.result && legacy[mapping.tool] && legacy[mapping.tool] !== "array",
  );

  it("covers the tools the web unwraps by name", () => {
    expect(unwrappers.length).toBeGreaterThan(0);
  });

  it.each(unwrappers)("%s reads the wrapper key the ledger records", (_command, mapping) => {
    const key = legacy[mapping.tool];
    const sentinel = [{ marker: mapping.tool }];
    const out = mapping.result!({ [key]: sentinel });
    expect(JSON.stringify(out)).toContain(mapping.tool);
  });
});
