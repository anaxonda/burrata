export interface RegionalChartEntry {
  rank: number;
  artist: string;
  title: string;
  worldRank: number | null;
  comparison: "matched" | "unmatched" | "ambiguous";
}

export interface RegionalChart {
  countryCode: string;
  asOf: string;
  windowDays: 7;
  countryUrl: string;
  worldUrl: string;
  entries: RegionalChartEntry[];
}

export type RegionalChartSort = "country" | "higher" | "unmatched";

export interface RegionalChartState {
  countryCode: string;
  result: RegionalChart | null;
  sort: RegionalChartSort;
  visible: number;
  failed?: boolean;
  evicted?: boolean;
  /** The page's countries this country was last taken from. */
  from?: string;
}

export const CHART_PAGE_SIZE = 25;
export function initialRegionalChart(): RegionalChartState {
  return { countryCode: "", result: null, sort: "country", visible: CHART_PAGE_SIZE };
}
