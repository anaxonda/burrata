// @ts-expect-error The app's TypeScript config carries no Node types; this runs in Node.
import { execFileSync } from "node:child_process";
// @ts-expect-error See above.
import { readFileSync } from "node:fs";
import { defineConfig } from "vitest/config";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { expandBreakpointTokens } from "./src/lib/breakpoints";
// Replaces the phone breakpoint tokens (src/lib/breakpoints.ts) inside @media and @container parameters.
const breakpointTokens = {
  postcssPlugin: "burrata-breakpoint-tokens",
  AtRule: {
    media(rule: { params: string }) { rule.params = expandBreakpointTokens(rule.params); },
    container(rule: { params: string }) { rule.params = expandBreakpointTokens(rule.params); },
  },
};
const runtimeEnv = (globalThis as typeof globalThis & {
  process?: { env?: Record<string, string | undefined> };
}).process?.env;
// The same build id the daemon reports (BURRATA_BUILD_ID, GITHUB_SHA or the git commit, 12 characters),
// so a web client and the server it talks to can tell whether they are the same build.
const buildId = (() => {
  const fromEnv = [runtimeEnv?.BURRATA_BUILD_ID, runtimeEnv?.GITHUB_SHA].find((value) => value && value.trim());
  if (fromEnv) return fromEnv.trim().slice(0, 12);
  try {
    return execFileSync("git", ["rev-parse", "--short=12", "HEAD"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim() || "unknown";
  } catch {
    return "unknown";
  }
})();
// Licences that must travel with every copy: this build is inside the desktop app, the server package and the APK.
const thirdPartyNotices = {
  name: "burrata-third-party-notices",
  apply: "build" as const,
  generateBundle(this: { emitFile: (file: { type: "asset"; fileName: string; source: string }) => string }) {
    this.emitFile({ type: "asset", fileName: "THIRD_PARTY_NOTICES.md", source: readFileSync("scripts/release/THIRD_PARTY_NOTICES.md", "utf8") });
  },
};
export default defineConfig({
  define: { __BURRATA_BUILD_ID__: JSON.stringify(buildId) },
  plugins: [svelte(), thirdPartyNotices],
  css: { postcss: { plugins: [breakpointTokens] } },
  test: { include: ["src/**/*.test.ts"], setupFiles: ["src/test-setup.ts"] },
  cacheDir: runtimeEnv?.BURRATA_VITE_CACHE_DIR ?? ".cache/vite",
  // Older iOS cannot read the `width<=…` form the minifier would otherwise write.
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    // Android hot-reload: scripts/dev/android-run dev proxies the daemon's API to the phone.
    ...(runtimeEnv?.BURRATA_DAEMON_PROXY
      ? {
          proxy: {
            "/v1": {
              target: runtimeEnv.BURRATA_DAEMON_PROXY,
              changeOrigin: true,
              ws: true,
              configure: (proxy: any) => {
                // The daemon only accepts browser requests whose Origin is its own host.
                proxy.on("proxyReq", (req: { setHeader: (k: string, v: string) => void; getHeader: (k: string) => unknown }, incoming: { headers: Record<string, string | string[] | undefined> }) => {
                  // Only the hot-reloaded app itself (same loopback origin as this dev server) is
                  // forwarded; a foreign Origin keeps its value and is refused by the daemon.
                  const origin = String(incoming.headers.origin ?? "");
                  const own = /^http:\/\/(127\.0\.0\.1|localhost):1420$/.test(origin);
                  if (!origin || own) req.setHeader("origin", runtimeEnv.BURRATA_DAEMON_PROXY as string);
                });
              },
            },
          },
        }
      : {}),
    watch: { ignored: ["**/.cache/**", "**/src-tauri/target/**", "**/target/**"] },
    ...(runtimeEnv?.BURRATA_PROTECTED_FRONTEND === "1" ? { watch: null, hmr: false } : {}),
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: { target: "es2021", cssTarget: "safari15" },
});
