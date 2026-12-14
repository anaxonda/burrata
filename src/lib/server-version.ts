/**
 * Version negotiation with the daemon (mirror of `burrata_core::api_version`).
 * The daemon sends `X-Burrata-Server: app=..; build=..; contract=..; min-client=..`
 * on every response; a contract mismatch is an error ("update needed"), a
 * different app version or build only a warning.
 */
import pkg from "../../package.json";

export const CONTRACT_VERSION = 1;
export const SERVER_HEADER = "X-Burrata-Server";
export const CLIENT_HEADER = "X-Burrata-Client";

export interface ServerInfo {
  appVersion: string;
  buildId: string;
  contractVersion: number;
  minClientContract: number;
}

export interface ClientInfo {
  appVersion: string;
  buildId: string;
  contractVersion: number;
}

export type VersionCheck =
  | { level: "ok" }
  | { level: "warning"; message: string }
  | { level: "error"; message: string };

/** Injected by vite.config.ts (the daemon's own build id); "unknown" where the build did not define it. */
declare const __BURRATA_BUILD_ID__: string | undefined;
const BUILD_ID = typeof __BURRATA_BUILD_ID__ === "string" && __BURRATA_BUILD_ID__ ? __BURRATA_BUILD_ID__ : "unknown";

export const WEB_CLIENT: ClientInfo = { appVersion: pkg.version, buildId: BUILD_ID, contractVersion: CONTRACT_VERSION };

export function clientHeaderValue(client: ClientInfo = WEB_CLIENT): string {
  return `app=${client.appVersion}; build=${client.buildId}; contract=${client.contractVersion}`;
}

export function parseServerHeader(text: string | null | undefined): ServerInfo | null {
  if (!text) return null;
  const fields = new Map<string, string>();
  for (const part of text.split(";")) {
    const index = part.indexOf("=");
    if (index > 0) fields.set(part.slice(0, index).trim(), part.slice(index + 1).trim());
  }
  const contract = Number(fields.get("contract"));
  const app = fields.get("app");
  if (!app || !Number.isInteger(contract)) return null;
  const min = Number(fields.get("min-client") ?? 1);
  return {
    appVersion: app,
    buildId: fields.get("build") ?? "",
    contractVersion: contract,
    minClientContract: Number.isInteger(min) ? min : 1,
  };
}

const describe = (app: string, build: string) => (build && build !== "unknown" ? `${app} (${build})` : app);

export function checkVersions(client: ClientInfo, server: ServerInfo): VersionCheck {
  const serverName = describe(server.appVersion, server.buildId);
  const clientName = describe(client.appVersion, client.buildId);
  if (client.contractVersion < server.minClientContract) {
    return { level: "error", message: `Update needed: the server (${serverName}) no longer supports this client (${clientName}). Reload or update the client.` };
  }
  if (client.contractVersion > server.contractVersion) {
    return { level: "error", message: `Update needed: the server (${serverName}) is older than this client (${clientName}). Update the server.` };
  }
  const known = (build: string) => build !== "" && build !== "unknown";
  const buildDiffers = known(client.buildId) && known(server.buildId) && client.buildId !== server.buildId;
  if (client.appVersion !== server.appVersion || buildDiffers) {
    return { level: "warning", message: `Server ${serverName} and client ${clientName} are different versions; some features may not work until both are updated.` };
  }
  return { level: "ok" };
}

/** Check a response's headers; an HTTP 426 is the server refusing this client. */
export function checkResponse(response: Pick<Response, "status" | "headers">, client: ClientInfo = WEB_CLIENT): VersionCheck {
  const server = parseServerHeader(response.headers.get(SERVER_HEADER));
  if (response.status === 426) {
    const name = server ? describe(server.appVersion, server.buildId) : "unknown";
    return { level: "error", message: `Update needed (server ${name}, client ${describe(client.appVersion, client.buildId)}). Reload or update the client.` };
  }
  return server ? checkVersions(client, server) : { level: "ok" };
}
