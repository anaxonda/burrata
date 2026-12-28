import type { FormGroup, FoundWord } from "./dictionaries";

/** Who a form of a verb is of, singular then plural. Languages not listed show 1, 2, 3. */
const PERSONS: Record<string, string> = {
  ca: "jo,tu,ell/ella,nosaltres,vosaltres,ells/elles", cs: "já,ty,on/ona,my,vy,oni", da: "jeg,du,han/hun,vi,I,de", de: "ich,du,er/sie/es,wir,ihr,sie",
  el: "εγώ,εσύ,αυτός/αυτή,εμείς,εσείς,αυτοί", en: "I,you,he/she/it,we,you,they", es: "yo,tú,él/ella,nosotros,vosotros,ellos/ellas",
  fr: "je,tu,il/elle,nous,vous,ils/elles", hu: "én,te,ő,mi,ti,ők", it: "io,tu,lui/lei,noi,voi,loro", la: "ego,tu,—,nos,vos,—", nl: "ik,jij,hij/zij,wij,jullie,zij",
  pl: "ja,ty,on/ona,my,wy,oni/one", pt: "eu,tu,ele/ela,nós,vós,eles/elas", ro: "eu,tu,el/ea,noi,voi,ei/ele", ru: "я,ты,он/она,мы,вы,они",
  sv: "jag,du,han/hon,vi,ni,de", tr: "ben,sen,o,biz,siz,onlar", uk: "я,ти,він/вона,ми,ви,вони",
};
export type PersonRow = { person: string; forms: string[] };
/** The rows of a tense, without persons that have no form. */
export function personRows(language: string, group: FormGroup): PersonRow[] {
  const names = PERSONS[language]?.split(",");
  return [group.singular, group.plural].flatMap((cells, plural) => cells.map((forms, person) => ({
    person: names?.[person + plural * 3] ?? `${person + 1} ${plural ? "plural" : "singular"}`, forms,
  }))).filter(row => row.forms.length);
}

export type WordSense = FoundWord["senses"][number] & { /** What the word in the song is of this one. */ grammar: string; /** Only an old word or spelling. */ old: boolean };
const plainBase = (base: string) => base.replace(/ '.*'$/, "");
const OLD = /^(\([^)]*\b(archaic|obsolete)\b|(archaic|obsolete)\b)/i;
const PERSON_WORDS: [RegExp, string][] = [[/\bfirst\/third-person\b/g, "1st/3rd person"], [/\bfirst\/second-person\b/g, "1st/2nd person"], [/\bsecond\/third-person\b/g, "2nd/3rd person"], [/\bfirst-person\b/g, "1st person"], [/\bsecond-person\b/g, "2nd person"], [/\bthird-person\b/g, "3rd person"]];
/** "1st person singular present of être"; what is of the same word is said once, at the end. */
function grammarLine(forms: string[], base: string): string {
  const ending = ` of ${base}`;
  const short = forms.map(form => PERSON_WORDS.reduce((text, [from, to]) => text.replace(from, to), form.replace(/^inflection of [^:]+: /, "")));
  const parts = short.map(form => form.endsWith(ending) ? form.slice(0, -ending.length) : form);
  return parts.length ? parts.join("; ") + (short.some(form => form.endsWith(ending)) ? ending : "") : `form of ${base}`;
}
/** The meanings of a word by base word, each with how the word is a form of it; old words last. */
export function wordSenses(found: FoundWord): WordSense[] {
  const bases = new Set(found.senses.map(sense => sense.word));
  const forms = found.entries.filter(entry => entry.base).flatMap(entry => {
    const own = plainBase(entry.base!);
    if (!entry.forms.length) return [{ word: entry.word, kind: entry.kind, base: own, form: "" }];
    // An entry may name another base in one of its forms: "fue" of ir and of ser.
    return entry.forms.map(form => {
      const text = form.replace(/ '[^']*'$/, "");
      const named = / of (\S+)$/.exec(text)?.[1];
      return { word: entry.word, kind: entry.kind, base: named && bases.has(named) ? named : own, form: text };
    });
  });
  const told = new Set<string>();
  const senses = found.senses.map(sense => {
    const key = `${sense.word}\0${sense.kind}`, mine = told.has(key) ? [] : forms.filter(form => form.base === sense.word && form.kind === sense.kind);
    told.add(key);
    const said = [...new Set(mine.map(form => form.form).filter(Boolean))];
    return { ...sense, grammar: mine.length ? `${mine[0]!.word}: ${grammarLine(said, sense.word)}` : "", old: sense.meanings.length > 0 && sense.meanings.every(meaning => OLD.test(meaning)) };
  });
  // Only old when there is something else to show.
  if (senses.every(sense => sense.old)) return senses.map(sense => ({ ...sense, old: false }));
  return [...senses.filter(sense => !sense.old), ...senses.filter(sense => sense.old)];
}
