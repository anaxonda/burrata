import { describe, expect, it } from "vitest";
import { sameRecording } from "./guest-radio";

describe("the online recording a guest's song radio starts from", () => {
  const song = { title: "Get Lucky (feat. Pharrell Williams and Nile Rodgers)", artist: "Daft Punk", durationSeconds: 367 };
  const album = { title: "Get Lucky (feat. Pharrell Williams and Nile Rodgers)", artist: "Daft Punk, Pharrell Williams, Nile Rodgers", durationSeconds: 370 };
  const edit = { title: "Get Lucky (Radio Edit - feat. Pharrell Williams and Nile Rodgers)", artist: "Daft Punk, Pharrell Williams, Nile Rodgers", durationSeconds: 249 };
  const cover = { title: "Get Lucky (feat. Charles Butler)", artist: "Beats Antique", durationSeconds: 368 };

  it("is found when the source credits more artists or leaves the guest out of the title", () => {
    expect(sameRecording(song, [cover, edit, null, album])).toBe(album);
    expect(sameRecording({ ...song, title: "Get Lucky" }, [album])).toBe(album);
  });

  it("is never a cover, another length or a remix", () => {
    expect(sameRecording(song, [cover, edit])).toBeUndefined();
    expect(sameRecording(song, [{ ...album, title: "Get Lucky (Remix)" }])).toBeUndefined();
    expect(sameRecording({ ...song, artist: "" }, [album])).toBeUndefined();
  });
});
