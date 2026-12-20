// Audit harness (scripts/dev/ui-audit.mjs `guest` scene): the web-guest library component alone in an app-shell, with canned data.
import { mount } from "svelte";
import "../style.css"; import "../desktop-layout.css"; import "../player.css"; import "../dropdown.css"; import "../phone-layout.css"; import "../np-layout.css";
import GuestLibrary from "../GuestLibrary.svelte";
const phone = innerWidth < 700;
const names = ["Night Drive", "Glass Harbour", "Paper Moons", "Slow Bloom", "Static Garden", "Low Tide Letters"];
const tracks = Array.from({ length: 30 }, (_, i) => ({ id: "g" + i, provider: "local", providerId: "g" + i, sourceUrl: "", artist: ["Aurora Vale", "Hollow Pines"][i % 2], title: names[i % 6] + (i === 2 ? " (Extended Anniversary Mix with a very long title)" : ""), album: "Glass Harbour", durationSeconds: 180 + i, favorite: false, provenance: {}, localAvailability: "available" }));
const call = async (cmd: string) => cmd === "list_collections" ? [{ id: "c1", name: "Late night", trackCount: 18, durationSeconds: 100 }, { id: "c2", name: "Road trip", trackCount: 32, durationSeconds: 200 }] : { tracks, total: tracks.length };
const shell = document.createElement("div");
shell.className = "app-shell" + (phone ? " phone" : "") + (new URLSearchParams(location.search).get("light") ? " light" : "");
shell.style.cssText = "height:100vh;display:flex;flex-direction:column;overflow:auto";
document.getElementById("app")!.appendChild(shell);
mount(GuestLibrary, { target: shell, props: { access: { savedLibrary: true, playlists: { mode: "all" }, jellyfin: true }, call: call as never, onPlay: () => {}, canCreate: true, browserPlaylists: true } as never });
