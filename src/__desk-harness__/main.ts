import { mount } from "svelte";
import WaveformSeek from "../WaveformSeek.svelte";
import SeekSlider from "../SeekSlider.svelte";

const params = new URLSearchParams(location.search);
const useWaveform = params.get("wf") !== "0";
const bins = Array.from({ length: 400 }, (_, i) => ({ min: -Math.abs(Math.sin(i / 7)) * 0.8, max: Math.abs(Math.sin(i / 7)) * 0.8 }));
const bookmarks = [30, 100, 104, 108].map((p, i) => ({ id: `b${i}`, name: `Bookmark ${p}`, note: "", positionSeconds: p }));
const log = (text: string) => { document.getElementById("log")!.textContent += text + " | "; };
let position = 10;
const common = { duration: 180, disabled: false, bookmarks, onSeek: (value: number) => { position = value; log(`seek ${value}`); (window as any).__seeked = value; }, onBookmarkRequest: (request: any) => { log(`request ${request.kind}`); (window as any).__request = request.kind; } };
const target = document.getElementById("app")!;
if (useWaveform) {
  mount(WaveformSeek, { target, props: { ...common, position, generation: 1, trackId: "t", playing: false, waveform: { generation: 1, trackId: "t", durationSeconds: 180, bins, source: "local-analysis", complete: true } as any } });
} else {
  mount(SeekSlider, { target, props: { ...common, position, playing: false } as any });
}
