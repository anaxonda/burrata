import { defineConfig } from "vitest/config";
import { svelte } from "@sveltejs/vite-plugin-svelte";
const runtimeEnv = (globalThis as typeof globalThis & {
  process?: { env?: Record<string, string | undefined> };
}).process?.env;
export default defineConfig({
  plugins: [svelte()],
  test: { include: ["src/**/*.test.ts"] },
  cacheDir: runtimeEnv?.BURRATA_VITE_CACHE_DIR ?? ".cache/vite",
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
  build: { target: "es2021" },
});
