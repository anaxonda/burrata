import { describe, expect, it } from "vitest";
import { radioSongNeedsSource, radioSongPlayFailed } from "./radio-song";

const radio = (provenance: unknown, provider = "radio_song") => ({ provider, provenance }) as never;

describe("radio song needs-a-source rule", () => {
  it("is shown only after a play attempt found no source", () => {
    expect(radioSongNeedsSource(radio({ radioPlayback: { failed: true } }))).toBe(true);
  });
  it("shows nothing for an unconfirmed song that has not failed to play (Jah Glory: review-confidence match)", () => {
    expect(radioSongNeedsSource(radio({ catalogVerified: false }))).toBe(false);
    expect(radioSongNeedsSource(radio({ catalog: { verified: false } }))).toBe(false);
    expect(radioSongNeedsSource(radio(null))).toBe(false);
  });
  it("clears once the song plays or is matched to a confirmed recording", () => {
    expect(radioSongNeedsSource(radio({ radioPlayback: { failed: false } }))).toBe(false);
    expect(radioSongNeedsSource(radio({ catalog: { verified: true }, radioPlayback: { failed: true } }))).toBe(false);
  });
  it("never applies to other providers", () => {
    expect(radioSongNeedsSource(radio({ radioPlayback: { failed: true } }, "youtube"))).toBe(false);
    expect(radioSongPlayFailed(radio({ radioPlayback: { failed: true } }, "youtube"))).toBe(true);
  });
});
