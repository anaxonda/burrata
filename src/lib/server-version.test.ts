import { describe, expect, it } from "vitest";
import { checkResponse, checkVersions, clientHeaderValue, parseServerHeader, type ClientInfo } from "./server-version";

const client: ClientInfo = { appVersion: "0.1.67", buildId: "aaaa", contractVersion: 1 };

describe("server version negotiation", () => {
  it("parses the server header", () => {
    expect(parseServerHeader("app=0.1.67; build=abc; contract=2; min-client=1")).toEqual({
      appVersion: "0.1.67", buildId: "abc", contractVersion: 2, minClientContract: 1,
    });
    expect(parseServerHeader("garbage")).toBeNull();
    expect(parseServerHeader(null)).toBeNull();
    expect(clientHeaderValue(client)).toBe("app=0.1.67; build=aaaa; contract=1");
  });

  it("errors on a contract mismatch and only warns on a different build", () => {
    const same = { appVersion: "0.1.67", buildId: "aaaa", contractVersion: 1, minClientContract: 1 };
    expect(checkVersions(client, same)).toEqual({ level: "ok" });
    const tooOld = checkVersions(client, { ...same, appVersion: "0.2.0", buildId: "bbbb", contractVersion: 2, minClientContract: 2 });
    expect(tooOld.level).toBe("error");
    expect((tooOld as { message: string }).message).toContain("server (0.2.0 (bbbb))");
    expect(checkVersions({ ...client, contractVersion: 3 }, same).level).toBe("error");
    expect(checkVersions(client, { ...same, buildId: "cccc" }).level).toBe("warning");
    expect(checkVersions({ ...client, buildId: "unknown" }, { ...same, buildId: "cccc" }).level).toBe("ok");
  });

  it("treats HTTP 426 as update needed", () => {
    const headers = new Headers({ "X-Burrata-Server": "app=0.2.0; build=bbbb; contract=2; min-client=2" });
    const verdict = checkResponse({ status: 426, headers }, client);
    expect(verdict.level).toBe("error");
    expect((verdict as { message: string }).message).toContain("Update needed (server 0.2.0 (bbbb), client 0.1.67 (aaaa))");
    expect(checkResponse({ status: 200, headers: new Headers() }, client)).toEqual({ level: "ok" });
  });
});
