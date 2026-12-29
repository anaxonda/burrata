// ISO 639-1 language choices; names come from the runtime's Unicode locale data.
const codes = "aa ab ae af ak am an ar as av ay az ba be bg bh bi bm bn bo br bs ca ce ch co cr cs cu cv cy da de dv dz ee el en eo es et eu fa ff fi fj fo fr fy ga gd gl gn gu gv ha he hi ho hr ht hu hy hz ia id ie ig ii ik io is it iu ja jv ka kg ki kj kk kl km kn ko kr ks ku kv kw ky la lb lg li ln lo lt lu lv mg mh mi mk ml mn mr ms mt my na nb nd ne ng nl nn no nr nv ny oc oj om or os pa pi pl ps pt qu rm rn ro ru rw sa sc sd se sg si sk sl sm sn so sq sr ss st su sv sw ta te tg th ti tk tl tn to tr ts tt tw ty ug uk ur uz ve vi vo wa wo xh yi yo za zh zu".split(" ");
const names = new Intl.DisplayNames(["en"], { type: "language" });
export const languages = codes.map(code => ({ code, name: code === "tw" ? "Twi" : names.of(code) ?? code }))
  // One without a name here comes last.
  .sort((a,b) => Number(a.name === a.code) - Number(b.name === b.code) || a.name.localeCompare(b.name));
export function languageName(value: string) { return languages.find(item => item.code === value || item.name.toLowerCase() === value.toLowerCase())?.name ?? value; }
