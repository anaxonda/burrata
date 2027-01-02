import {describe,it,expect} from "vitest";
import failureContracts from "./playback-failure-conformance.json";
import {appendTrackFailure, FIXED_RESOLVER_FAILURES, MAX_RECENT_TRACK_FAILURES, safeTrackFailureText, trackFailureCategory, shouldSkipFailedTrack, classifyPlaybackFailure, shouldSkipRecording, shouldAdvanceAfterExhaustedFailure} from "./playback-failure";
describe("automatic queue failure classification",()=>{
  it("recognizes exhausted recording failures before title words",()=>{
    for(const reason of ["No playable audio match was found for Network — Connection (Cancel Mix)","The resolved audio source identity does not match this recording","This source has no supported audio stream","Private video","Video has been removed"])
      expect(shouldSkipFailedTrack(reason),reason).toBe(true);
  });
  it("skips only the exact verified-source identity mismatch as a terminal recording error",()=>{
    const reason = "Verified source identity mismatch";
    expect(classifyPlaybackFailure(reason)).toEqual({category:"recording_identity_mismatch",stage:"resolver",scope:"recording",retryable:false});
    expect(shouldSkipFailedTrack(reason)).toBe(true);
    for (const nearMiss of ["verified source identity mismatch", "Verified source identity mismatch: extra detail", "HTTP 403 unavailable"])
      expect(shouldSkipFailedTrack(nearMiss), nearMiss).toBe(false);
  });
  it("retains global failures and unknown errors even when unavailable appears",()=>{
    for(const reason of ["HTTP 403 unavailable", "HTTP 404 unavailable", "HTTP 410 unavailable", "Cancelled", "Network connection unavailable","HTTP 429 unavailable","HTTP status 503 unavailable","status code 502 unavailable","HTTP 500 unavailable","HTTP 504 unavailable","rate limit: unavailable","audio output device unavailable","20-second playback deadline","timeout: unavailable","temporarily unavailable","Unknown playback failure"])
      expect(shouldSkipFailedTrack(reason),reason).toBe(false);
  });
  it("classifies only the exact fixed resolver outcomes and skips each terminal recording failure",()=>{
    const contracts = [
      [FIXED_RESOLVER_FAILURES.noAudioResults, "no_audio_results"],
      [FIXED_RESOLVER_FAILURES.recordingIdentityUnverified, "recording_identity_unverified"],
      [FIXED_RESOLVER_FAILURES.missingDurationIdentityUnverified, "recording_identity_unverified"],
      [FIXED_RESOLVER_FAILURES.soulseekDownloadRequired, "unsupported_audio_stream"],
    ] as const;
    for (const [reason, category] of contracts) {
      expect(shouldSkipFailedTrack(reason), reason).toBe(true);
      expect(trackFailureCategory(reason), reason).toBe(category);
    }
    for (const nearMiss of [
      `${FIXED_RESOLVER_FAILURES.noAudioResults} extra`,
      FIXED_RESOLVER_FAILURES.noAudioResults.toLowerCase(),
      "No results: network connection unavailable",
    ]) {
      expect(trackFailureCategory(nearMiss), nearMiss).toBe("failed_with_reason");
      expect(shouldSkipFailedTrack(nearMiss), nearMiss).toBe(false);
    }
  });
});


describe("bounded queue failure history", () => {
  const track = {id:"same-recording",provider:"spotify",providerId:"same",title:"Exact recording",artist:"Artist",sourceUrl:"https://source.invalid/?token=secret",favorite:false,provenance:{}};
  it("retains the most recent 64 occurrences and independent retries", () => {
    let history: import("./types").PlaybackTrackFailure[] = [];
    for (let i=0;i<70;i++) history=appendTrackFailure(history,track,{queueRevision:"queue-a",generation:i,operationId:`op-${i}`,entryId:`entry-${i}`,outcome:"skipped"},"No playable audio match was found");
    expect(history).toHaveLength(MAX_RECENT_TRACK_FAILURES);
    expect(history[0]?.entryId).toBe("entry-6");
    expect(history[history.length-1]?.entryId).toBe("entry-69");
    history=appendTrackFailure(history,track,{queueRevision:"queue-a",generation:71,operationId:"retry",entryId:"entry-69",outcome:"queue_exhausted"},"HTTP 404 unavailable");
    expect(history.slice(-2).map(item=>item.entryId)).toEqual(["entry-69","entry-69"]);
    expect(history[history.length-1]?.category).toBe("failed_with_reason");
    expect(history[history.length-1]?.outcome).toBe("queue_exhausted");
  });
  it("redacts sources, paths, and credentials before storing the allowlisted DTO", () => {
    const reason='HTTP 404 https://private.invalid/?token=url-secret /home/private/music.flac C:\\private\\music.flac file:///tmp/secret token=token-secret cookie=cookie-secret api_key=api-secret Authorization: Bearer bearer-secret';
    const [failure]=appendTrackFailure([], {...track,title:reason}, {queueRevision:"queue-a",generation:1,operationId:"https://private.invalid/op",entryId:"entry-1",outcome:"skipped"},reason);
    const encoded=JSON.stringify(failure);
    for (const secret of ["private.invalid","url-secret","music.flac","token-secret","cookie-secret","api-secret","bearer-secret","sourceUrl"]) expect(encoded).not.toContain(secret);
    expect(failure?.operationId).toBeNull();
    expect(safeTrackFailureText("Remix / Full Vocal Version /home/private/music.flac"))
      .toBe("Remix / Full Vocal Version [source]");
    expect(safeTrackFailureText("x".repeat(400))).toHaveLength(250);
  });
  it("categorizes only exact resolver outcomes and never infers no-match from a title", () => {
    expect(trackFailureCategory("No playable audio match was found for Network — Cancel Mix")).toBe("no_playable_match");
    expect(trackFailureCategory("Video unavailable: No playable audio match was found")).toBe("failed_with_reason");
    expect(trackFailureCategory("This source has no supported audio stream")).toBe("unsupported_audio_stream");
    expect(trackFailureCategory("The resolved audio source identity does not match this recording")).toBe("source_identity_mismatch");
  });
});


describe("typed playback failure contract", () => {
  it("matches the shared native policy fixtures", () => {
    for (const item of failureContracts) {
      expect(classifyPlaybackFailure(item.reason), item.reason).toEqual(item.failure);
      expect(shouldSkipFailedTrack(item.reason), item.reason).toBe(item.skip);
    }
  });
  it("uses typed detail before a legacy reason and never skips shared or source failures", () => {
    const source = classifyPlaybackFailure("HTTP 403 expired URL");
    expect(shouldSkipFailedTrack("Private video", source)).toBe(false);
    expect(shouldSkipRecording({...source, scope:"recording"})).toBe(false);
    const exhausted = classifyPlaybackFailure(FIXED_RESOLVER_FAILURES.noAudioResults);
    expect(shouldSkipFailedTrack("Unknown playback failure", exhausted)).toBe(true);
    for (const scope of ["global", "operation", "source", "unknown"] as const) expect(shouldSkipRecording({...exhausted, scope})).toBe(false);
    expect(shouldSkipRecording({...exhausted, retryable:true})).toBe(false);
  });
});

describe("exhausted queue attempts", () => {
  it("advances after per-item network, timeout, access, and unknown failures", () => {
    for (const reason of ["network connection failed", "playback deadline exceeded", "HTTP 403", "decoder failed", "Local file is missing or has changed. Reconnect its folder or choose another file.", "Local audio is not registered in the library"]) {
      expect(shouldAdvanceAfterExhaustedFailure(reason), reason).toBe(true);
    }
  });
  it("does not advance for cancellation or shared output and storage failures", () => {
    for (const reason of ["", "request cancelled", "audio output device unavailable", "disk full", "disk quota exceeded", "os error 122", "helper_unpack_failed", "storage_unavailable", "local file permission denied"]) {
      expect(shouldAdvanceAfterExhaustedFailure(reason), reason).toBe(false);
    }
  });
});

describe("truncateAtSentence", () => {
  it("keeps the complete final sentence of a long failure reason", async () => {
    const { truncateAtSentence } = await import("./playback-failure");
    const reason = `${"Resolver detail that is long. ".repeat(7)}Open the catalog source or choose another source.`;
    expect(reason.length).toBeGreaterThan(180);
    expect(truncateAtSentence(reason, 400)).toBe(reason);
    const cut = truncateAtSentence(reason, 230);
    expect(cut.endsWith(".")).toBe(true);
    expect(cut).not.toMatch(/source or\.?$/);
    expect(truncateAtSentence("word ".repeat(100), 50).endsWith("…")).toBe(true);
  });
});

describe("a Monochrome that is gone", () => {
  it("is named in plain words and classified by what the other sources found", () => {
    expect(classifyPlaybackFailure(FIXED_RESOLVER_FAILURES.unsureMonochromeUnavailable).category).toBe("recording_identity_mismatch");
    expect(classifyPlaybackFailure(FIXED_RESOLVER_FAILURES.noneMonochromeUnavailable).category).toBe("no_match");
    expect(classifyPlaybackFailure(FIXED_RESOLVER_FAILURES.monochromeUnavailable).category).toBe("source_unavailable");
    expect(trackFailureCategory(FIXED_RESOLVER_FAILURES.unsureMonochromeUnavailable)).toBe("recording_identity_unverified");
  });
});
