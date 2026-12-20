// Visual + perf harness for the unified seek displays: ?c=bar|grid &light=1 &z=8|12|16|whole &tint=red &play=1 &m=1 (markers) &p=<position s>
import { createClassComponent } from "svelte/legacy";
import WaveformSeek from "../WaveformSeek.svelte";
import BeatGridSeek from "../BeatGridSeek.svelte";

const q = new URLSearchParams(location.search);
const kind = q.get("c") ?? "bar", play = q.get("play") === "1", markers = q.get("m") !== "0";
if (q.get("light") === "1") document.getElementById("shell")!.classList.add("light");
const duration = 240;
const bins = Array.from({ length: 1200 }, (_, i) => { const a = Math.min(0.95, 0.2 + 0.7 * Math.abs(Math.sin(i / 9)) * (0.5 + 0.5 * Math.abs(Math.sin(i / 90)))); return { min: -a, max: a }; });
const waveform = { generation: 1, trackId: "t", durationSeconds: duration, bins, source: "local-analysis", complete: true } as any;
const bookmarks = markers ? [30, 100, 104, 108, 200].map((p, i) => ({ id: `b${i}`, name: `Bookmark ${p}`, note: "", positionSeconds: p })) : [];
const noteAnchors = markers ? [{ id: "n1", positionSeconds: 60, body: "A note" }] as any : [];
const detections = markers ? [{ title: "Detected song", artist: "Someone", detectedAtSeconds: 140, capturedStartSeconds: 120, capturedEndSeconds: 170, observedAt: "2026-01-01T00:00:00Z" }] as any : [];
const cover = (c: string) => `data:image/svg+xml;utf8,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 200"><rect width="200" height="200" fill="${c}"/><circle cx="100" cy="100" r="60" fill="#fff" opacity=".3"/></svg>`)}`;
const tint = q.get("tint");
let position = Number(q.get("p") ?? 63);
const target = document.getElementById("app")!;
const log = (t: string) => { document.getElementById("log")!.textContent += t + " | "; };
const onSeek = (v: number) => { position = v; (window as any).__seeked = v; log(`seek ${v.toFixed(2)}`); comp.$set(propsFor()); };
const track = { id: "t", title: "Night Drive", artist: "Aurora Vale", key: "Am", provenance: { bpmAnalysis: { bpm: 120, confidence: 0.9, beatGrid: { firstBeatMs: 0, beatsPerBar: 4, downbeatOffsetMs: 0, sections: [{ startMs: 0, bpm: 120 }] } } } } as any;
const propsFor = (): any => kind === "bar"
  ? { position, duration, disabled: false, onSeek, bookmarks, noteAnchors, detections, generation: 1, trackId: "t", playing: play, waveform, onBookmarkRequest: (r: any) => log(`request ${r.kind}`) }
  : { track, positionSec: position, duration, playing: play, canSeek: true, waveform, zoom: q.get("z") === "whole" ? "whole" : Number(q.get("z") ?? 12), bookmarks, noteAnchors, detections, coverUrl: tint ? cover(tint) : null, placement: "bar", showTitle: true, album: "Glass Harbour", snap: false, onSeek, onZoomChange: (z: any) => { (window as any).__zoom = z; comp.$set({ zoom: z }); } };
if (kind === "bar") target.id = "bar";
const comp = createClassComponent({ component: (kind === "bar" ? WaveformSeek : BeatGridSeek) as any, target, props: propsFor() });
if (play) { const t0 = performance.now(), p0 = position; setInterval(() => { position = p0 + (performance.now() - t0) / 1000; comp.$set(propsFor()); }, 250); }
