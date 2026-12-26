import { expect, it } from "vitest";
import { parseYoutubePlaylistLink } from "./youtube-playlist-link";

it("accepts playlist addresses only", () => {
  const opens = "https://www.youtube.com/playlist?list=PLfixture123";
  expect(parseYoutubePlaylistLink(" https://music.youtube.com/playlist?list=PLfixture123&si=x ")).toBe(opens);
  expect(parseYoutubePlaylistLink("https://youtube.com/playlist?list=PLfixture123")).toBe(opens);
  for (const value of ["boards of canada", "https://www.youtube.com/watch?v=abcdefghijk&list=PLfixture123",
    "http://www.youtube.com/playlist?list=PLfixture123", "https://evil.example/playlist?list=PLfixture123",
    "https://www.youtube.com/playlist?list=LL"]) expect(parseYoutubePlaylistLink(value)).toBeNull();
});
