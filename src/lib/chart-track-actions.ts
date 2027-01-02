import type { ComponentProps } from "svelte";
import type TrackList from "../TrackList.svelte";
import type { Track } from "./types";

/** What the app does with a song row, handed to the chart past the pages in between. */
export const CHART_TRACK_ACTIONS = Symbol("chart track actions");

export type ChartTrackActions = Pick<ComponentProps<typeof TrackList>,
  "onQueue" | "onNext" | "onDownload" | "onFavorite" | "onPlaylist" | "onAddSelectedToPlaylist" | "onArtist" | "onAlbum" | "onInfo" | "onContext"
  | "playingTrack" | "bufferingTrack" | "playingTrackId" | "bufferingTrackId" | "paused"> & {
  onPlay?: (track: Track, list: Track[], index: number) => void | Promise<void>;
  onQueueTracks?: (tracks: Track[], mode: "next" | "append") => unknown;
};
