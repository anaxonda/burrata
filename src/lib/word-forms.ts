import type { FormGroup } from "./dictionaries";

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
