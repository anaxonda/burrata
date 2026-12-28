/** Words of lyrics: where they are, what is written together with them, and what language a song is in. No request is made. */

export type Piece = { text: string; start: number; word: boolean };
type Segmenter = { segment(text: string): Iterable<{ segment: string; index: number; isWordLike?: boolean }> };
const segmenters = new Map<string, Segmenter | null>();
function segmenter(language: string): Segmenter | null {
  let found = segmenters.get(language);
  if (found === undefined) {
    const Segmenter = (Intl as unknown as { Segmenter?: new (language: string | undefined, options: { granularity: "word" }) => Segmenter }).Segmenter;
    try { found = Segmenter ? new Segmenter(language || undefined, { granularity: "word" }) : null; } catch { found = null; }
    segmenters.set(language, found);
  }
  return found;
}

/** A line cut into words and what is between them; together the pieces are the line. */
export function pieces(line: string, language = ""): Piece[] {
  const cutter = segmenter(language);
  if (cutter) return [...cutter.segment(line)].map(({ segment, index, isWordLike }) => ({ text: segment, start: index, word: Boolean(isWordLike) && /\p{L}/u.test(segment) }));
  const out: Piece[] = [];
  let end = 0;
  for (const match of line.matchAll(/[\p{L}\p{M}\p{N}]+(?:['’][\p{L}\p{M}\p{N}]+)*/gu)) {
    if (match.index > end) out.push({ text: line.slice(end, match.index), start: end, word: false });
    out.push({ text: match[0], start: match.index, word: /\p{L}/u.test(match[0]) });
    end = match.index + match[0].length;
  }
  if (end < line.length) out.push({ text: line.slice(end), start: end, word: false });
  return out;
}

const UNSPACED = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Thai}\p{Script=Lao}\p{Script=Khmer}\p{Script=Myanmar}]/u;
/** Whether `pieces` finds single words in this text: some languages write no spaces, and an old browser cannot cut those. */
export const cutsWords = (text: string, language = ""): boolean => segmenter(language) !== null || !UNSPACED.test(text);

const JOINERS = /^[-‐‑'’]$/;
const NO_SPACES = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/u;
/** The word with what is written together with it, longest first: arc-en-ciel for ciel, goin' for goin, 食べた for 食べ. */
export function longerWords(list: Piece[], at: number): string[] {
  const word = list[at];
  if (!word?.word) return [];
  const out: string[] = [];
  if (NO_SPACES.test(word.text)) {
    // The cutter also cuts 食べた into 食 and べた: an ending belongs to the kanji before it.
    const ending = /^\p{Script=Hiragana}+$/u.test(word.text);
    let first = at;
    while (ending && first > at - 2 && list[first - 1]?.word && !/\p{Script=Han}/u.test(list[first]!.text) && NO_SPACES.test(list[first - 1]!.text)) first--;
    if (!/\p{Script=Han}/u.test(list[first]!.text)) first = at;
    for (let from = first; from <= at; from++) {
      const some: string[] = [];
      let text = "";
      for (let next = from; next < list.length && next <= at + 3 && list[next]!.word; next++) {
        text += list[next]!.text;
        if ([...text].length > 8) break;
        if (next > from && next >= at) some.unshift(text);
      }
      out.push(...some);
    }
    return out.slice(0, 8);
  }
  const joined = (index: number) => JOINERS.test(list[index]?.text ?? "");
  let from = at, to = at;
  while (joined(from - 1) && list[from - 2]?.word) from -= 2;
  while (joined(to + 1) && list[to + 2]?.word) to += 2;
  const text = (a: number, b: number) => list.slice(a, b + 1).map(piece => piece.text).join("");
  const apostrophe = (index: number) => /^['’]$/.test(list[index]?.text ?? "");
  if (apostrophe(to + 1)) out.push(text(from, to + 1));
  if (apostrophe(from - 1)) out.push(text(from - 1, to));
  if (from < at || to > at) out.push(text(from, to));
  return out.filter(candidate => candidate.length <= 200);
}

/** Letters that belong together: a song may mix two, such as Korean and English. */
export type Script = "latin" | "cyrillic" | "greek" | "hebrew" | "arabic" | "devanagari" | "hangul" | "cjk" | "other";
const SCRIPTS: [Script, RegExp][] = [
  ["hangul", /\p{Script=Hangul}/u], ["cjk", NO_SPACES], ["latin", /\p{Script=Latin}/u], ["cyrillic", /\p{Script=Cyrillic}/u], ["greek", /\p{Script=Greek}/u],
  ["hebrew", /\p{Script=Hebrew}/u], ["arabic", /\p{Script=Arabic}/u], ["devanagari", /\p{Script=Devanagari}/u],
];
export const scriptOf = (word: string): Script | null => SCRIPTS.find(([, letters]) => letters.test(word))?.[0] ?? null;
/** By their letters; all others are written in Latin ones. Captions may be in any language. */
const LANGUAGE_SCRIPT: Record<string, Script> = { ko: "hangul", ja: "cjk", zh: "cjk", ru: "cyrillic", uk: "cyrillic", el: "greek", grc: "greek", he: "hebrew", ar: "arabic", fa: "arabic", hi: "devanagari",
  bg: "cyrillic", sr: "cyrillic", mk: "cyrillic", be: "cyrillic", kk: "cyrillic", ky: "cyrillic", mn: "cyrillic", tg: "cyrillic", yi: "hebrew", iw: "hebrew", ur: "arabic", ps: "arabic", sd: "arabic", ug: "arabic", mr: "devanagari", ne: "devanagari", sa: "devanagari",
  ...Object.fromEntries("th lo km my ka hy am ti ta te ml kn bn as gu pa or si bo dz dv".split(" ").map(code => [code, "other"])) };
export const languageScript = (language: string): Script => LANGUAGE_SCRIPT[language] ?? "latin";

/** Small words that songs are full of and that few other languages have. */
const COMMON: Record<string, string> = {
  en: "the and you i to my me your is it in of that on for we be with but don't i'm it's all just what this have",
  fr: "je tu le les des et est pas une un dans que qui mon moi toi pour sur plus vous nous j'ai c'est elle il au avec ce mais",
  es: "que el la los y no me mi yo tu es un una por con para como si lo las del pero más te quiero cuando porque está",
  de: "ich du und der die das nicht ist ein eine mir mich dir wir es zu mit auf den dich wie so was sie wenn nur bin",
  it: "che non di il è un una mi ti per io tu sono con ma come più la lo gli se del della questo quando sei e perché",
  pt: "que não o a eu você de um uma é me meu com pra para do da os as mais se por minha quando em são tudo",
  nl: "ik je het de een en van niet dat is me mijn jij we wat in op maar voor met zijn als die er naar wil",
  sv: "jag du och det är inte en att som på mig dig vi min för med har av när om så här bara ett kan",
  da: "jeg du og det er ikke en at som på mig dig vi min for med har af når om så her kun et kan hvad",
  pl: "nie to się w i na że jest mnie ja ty co jak z do mi tak już ale czy dla tylko mam być gdy",
  cs: "já ty a to se je na že v ne mi mě jsem jak co když tak už jen si pro byl jsi s kde",
  ro: "nu și sunt eu tu să în e o că mă te ce un pe la din mai cu când dar mea este îmi fi",
  hu: "a az nem és hogy én te egy van is de mint ha már csak meg volt még ez el minden kell vagy úgy",
  tr: "bir bu ben sen ve de da ne için gibi beni seni benim senin çok var yok mi daha her kadar o aşk bana",
  ca: "que no el la i jo tu amb per és un una em més els les del meu si quan però com sóc això aquest",
  la: "et in est non sed qui quae cum ad ut te me tu mihi tibi sum nos deus domine ab ex sunt nobis",
};
const COMMON_SETS = Object.entries(COMMON).map(([language, words]) => [language, new Set(words.split(" "))] as const);
/** Letters that say more than the words of a short text. */
const LETTERS: Record<string, RegExp> = { pt: /[ãõ]/g, es: /[ñ¿¡]/g, de: /ß/g, pl: /[ąęłńśźż]/g, cs: /[ěřů]/g, ro: /[ășțşţ]/g, hu: /[őű]/g, tr: /[ğış]/g, da: /[æø]/g, ca: /l·l/g, fr: /[œêù]/g };

function latinScores(text: string) {
  const words = text.toLowerCase().replace(/’/g, "'").match(/[\p{L}\p{M}]+(?:'[\p{L}\p{M}]+)*/gu) ?? [];
  if (!words.length) return null;
  const score = (language: string, common: ReadonlySet<string>) =>
    words.filter(word => common.has(word)).length + Math.min(words.length * 0.2, (text.match(LETTERS[language] ?? /$^/g) ?? []).length * 0.5);
  const [best, second] = COMMON_SETS.map(([language, common]) => ({ language, score: score(language, common) })).sort((a, b) => b.score - a.score);
  const different = new Set(words.filter(word => COMMON_SETS.find(([language]) => language === best!.language)![1].has(word))).size;
  return { language: best!.language, share: best!.score / words.length, different, lead: best!.score / Math.max(second!.score, 0.5) };
}
function latinLanguage(text: string): string | null {
  const best = latinScores(text);
  // A language that is not known here shares a few of these words with others.
  return best && best.different > 1 && best.share >= 0.12 && best.lead > 1 ? best.language : null;
}

/** What language each kind of letters in a song is in. Called once for the whole song. */
export function detectLanguages(text: string): Partial<Record<Script, string>> {
  const out: Partial<Record<Script, string>> = {};
  const has = (letters: RegExp) => letters.test(text);
  if (has(/\p{Script=Hangul}/u)) out.hangul = "ko";
  if (has(NO_SPACES)) out.cjk = has(/[\p{Script=Hiragana}\p{Script=Katakana}]/u) ? "ja" : "zh";
  if (has(/\p{Script=Greek}/u)) out.greek = "el";
  if (has(/\p{Script=Hebrew}/u)) out.hebrew = "he";
  if (has(/\p{Script=Arabic}/u)) out.arabic = has(/[پچژگی]/u) ? "fa" : "ar";
  if (has(/\p{Script=Devanagari}/u)) out.devanagari = "hi";
  if (has(/[іїєґ]/iu)) out.cyrillic = "uk";
  else if (has(/[ыэё]/iu)) out.cyrillic = "ru";
  const latin = latinLanguage(text);
  if (latin) out.latin = latin;
  return out;
}

/** Written without accents by themselves. Any other language without a single one may be another in Latin letters: romanised lyrics. */
const PLAIN = new Set(["en", "nl", "it"]);
const sureLatin = (text: string) => {
  const best = latinScores(text);
  return best && best.different > 3 && best.share >= 0.2 && best.lead >= 1.4 && (PLAIN.has(best.language) || /[^\p{ASCII}\p{P}\p{S}\s]/u.test(text)) ? best.language : null;
};
/** A sign of one of these says about as much as this many Latin letters. */
const WEIGHT: Partial<Record<Script, number>> = { cjk: 2.5, hangul: 2 };
/**
 * The language that most of a song is in, to choose what it is translated into; null as language when it is not certain.
 * `whole`: hardly anything in it is in other letters.
 */
export function mainLanguage(lines: readonly string[]): { script: Script; language: string | null; whole: boolean } | null {
  const text = [...new Set(lines.map(line => line.trim()).filter(Boolean))].join("\n");
  const letters = SCRIPTS.map(([script, one]) => [script, (text.match(new RegExp(one.source, "gu")) ?? []).length * (WEIGHT[script] ?? 1)] as const).sort((a, b) => b[1] - a[1]);
  const [script, most] = letters[0]!, all = letters.reduce((sum, [, count]) => sum + count, 0);
  if (all < 20) return null;
  const language = script === "latin" ? sureLatin(text.replace(/[^\p{Script=Latin}\p{M}\p{P}\s]/gu, " ")) : detectLanguages(text)[script] ?? null;
  return { script, language: most / all < 0.6 ? null : language, whole: most / all >= 0.9 };
}
const RUN = 4;
/**
 * The one language of a song, to tell a translation service; null when it is not certain or when the song mixes
 * languages, and the service finds out by itself.
 */
export function songLanguage(lines: readonly string[]): string | null {
  const texts = [...new Set(lines.map(line => line.trim()).filter(Boolean))], text = texts.join("\n");
  const letters = SCRIPTS.map(([script, one]) => [script, (text.match(new RegExp(one.source, "gu")) ?? []).length] as const).filter(([, count]) => count);
  const all = letters.reduce((sum, [, count]) => sum + count, 0);
  const [script, most] = letters.sort((a, b) => b[1] - a[1])[0] ?? [];
  // A word or two of English is in many songs.
  if (!script || all < 20 || most! / all < 0.9) return null;
  if (script !== "latin") {
    const found = detectLanguages(text)[script] ?? null;
    // Letters that these languages share with others that are not told apart here.
    if (script === "cyrillic") return /[ўјљњћђџѓќәғқңөұүһ]/iu.test(text) || (found === "uk" && /[ыэъ]/iu.test(text)) ? null : found;
    if (script === "arabic") return /[ٹڈڑےںھێۆڵڕەۇۈ]/u.test(text) ? null : found;
    return script === "devanagari" || found === "zh" ? null : found;
  }
  const language = sureLatin(text);
  if (!language) return null;
  for (let at = 0; at + RUN <= texts.length; at++) {
    const other = sureLatin(texts.slice(at, at + RUN).join("\n"));
    if (other && other !== language) return null;
  }
  return language;
}
