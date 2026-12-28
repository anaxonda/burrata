import { call } from "./api";
import type { PhraseModel } from "./lyrics-lookup.svelte";

/** The offline dictionaries of the host (crates/burrata-providers/src/dictionaries.rs). */
export type DictionaryListing = { language: string; name: string; bytes: number; installed: boolean; download?: { received: number; total: number; error?: string } };
export type FormGroup = { name: string; met: boolean; singular: string[][]; plural: string[][]; any: string[] };
export type FormTable = { word: string; kind: string; tenses: FormGroup[]; others: FormGroup[]; met: string[] };
export type FoundWord = {
  word: string;
  entries: { word: string; kind: string; gender?: string; base?: string; forms: string[] }[];
  senses: { word: string; kind: string; gender?: string; meanings: string[]; of?: string }[];
  tables: FormTable[];
  /** Every second piece of a text is the word itself. */
  examples: { kind: string; text: string[]; translation?: string[] }[];
  page: string;
};
export type WordAnswer = { language: string; name: string; installed: boolean; bytes?: number; found: FoundWord | null };

export const listDictionaries = async (): Promise<DictionaryListing[]> => (await call<{ items: DictionaryListing[] }>("list_dictionaries")).items;
export const lookupWord = (language: string, word: string, longer: string[], startsLine: boolean): Promise<WordAnswer> =>
  call<WordAnswer>("lookup_dictionary_word", { language, word, ...(longer.length ? { longer } : {}), ...(startsLine ? { startsLine } : {}) });
/** The same answer from English Wiktionary, asked by the host; without tables of forms. */
export const lookupWordOnline = (language: string, word: string, longer: string[], startsLine: boolean): Promise<{ language: string; name: string; found: FoundWord | null }> =>
  call("lookup_word_online", { language, word, ...(longer.length ? { longer } : {}), ...(startsLine ? { startsLine } : {}) });
export const removeDictionary = (language: string): Promise<unknown> => call("remove_dictionary", { language });
export type PhraseAnswer = { text: string; targetLanguage: string; provider: string; model?: string; meanings?: { kind: string; words: string[] }[] };
/** `meanings` also asks what a single word can mean otherwise. `into`: another language than the main one of the host. `model`: the AI model that may be asked, which can cost money; without it the host asks only the free service. */
export const translatePhrase = ({ text, context, language, into, meanings, model }: { text: string; context?: string; language?: string | null; into?: string; meanings?: boolean; model?: PhraseModel }): Promise<PhraseAnswer> =>
  call("translate_lyrics_phrase", { text, ...(context ? { context } : {}), ...(language ? { language } : {}), ...(into ? { targetLanguage: into } : {}), ...(meanings ? { meanings } : {}), ...(model ? { allowModel: { use: model.use, baseUrl: model.baseUrl, model: model.model } } : {}) });
export type WordExplanation = { meaning: string; base: string; grammar: string; idiom: string; model: string };
/** Asks the configured AI model about a word; it gets these lines and nothing else about the song. */
export const explainWord = (word: string, lines: { line: string; before: string[]; after: string[] }, language: string | null, into?: string): Promise<WordExplanation> =>
  call("explain_lyrics_word", { word, ...lines, ...(language ? { language } : {}), ...(into ? { targetLanguage: into } : {}) });

const pause = (ms: number) => new Promise<void>(done => setTimeout(done, ms));
/** Downloads a dictionary and tells how far it is (0 to 1). It goes on in the host when `signal` ends the waiting. */
export async function downloadDictionary(language: string, progress: (part: number) => void, signal?: AbortSignal, every = 500): Promise<void> {
  await call("download_dictionary", { language });
  while (!signal?.aborted) {
    const one = (await listDictionaries()).find(item => item.language === language);
    if (one?.installed) return;
    if (!one?.download) throw new Error("The download was stopped");
    if (one.download.error) throw new Error(one.download.error);
    progress(one.download.total > 0 ? Math.min(1, one.download.received / one.download.total) : 0);
    await pause(every);
  }
}
export const megabytes = (bytes: number): string => `${Math.max(1, Math.round(bytes / 1e6))} MB`;
