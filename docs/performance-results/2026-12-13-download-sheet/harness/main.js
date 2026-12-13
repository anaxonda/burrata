import { mount } from "svelte";
import { setTransport } from "../../../../src/lib/transport";
import Sheet from "./Sheet.svelte";
import "../../../../src/style.css";

const peer = (i, o = {}) => ({
  key: `slskd:p${i}`, id: `p${i}`, provider: "slskd", url: "", title: `Rita Payes - Bewitched (${i}).flac`, uploader: `peer${i}`, durationSeconds: 201 + i,
  permission: "allowed", confidence: i < 3 ? "high" : "medium", score: 0.9 - i / 20, official: false,
  reasons: [i % 2 ? "availability:free-upload-slot" : "availability:queued-remotely", ...(i % 2 ? [] : [`availability:queue-length:${i * 4}`])],
  formats: [{ id: "f", codec: i % 3 ? "flac" : "mp3", extension: i % 3 ? "flac" : "mp3", bitrate: i % 3 ? null : 320, lossless: !!(i % 3) }],
  source: { kind: "soulseek", username: `peer${i}`, filename: `Bewitched ${i}`, size_bytes: (i % 3 ? 31 : 8) * 1_048_576 }, ...o,
});
setTransport({
  call: async (command, args) => {
    if (command === "remote_download" && args.action === "candidates") return { items: args.args.providerId === "slskd" ? Array.from({ length: 8 }, (_, i) => peer(i + 1)) : [] };
    throw new Error(`Unexpected: ${command}`);
  },
  listen: async () => () => {}, assetUrl: p => p,
  capabilities: () => ({ tauri: false, fileDialogs: false, fileDrop: false, assetUrls: false, uiBridge: false, web: true }),
});
mount(Sheet, { target: document.querySelector("#app") });
