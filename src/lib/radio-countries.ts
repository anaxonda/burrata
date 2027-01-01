type Country = { code: string; name: string };

let countryList: Country[] | undefined;

/** Directory filters accept ISO country codes. DisplayNames supplies labels without sending a lookup. */
export function stationCountries(): Country[] {
  if (countryList) return countryList;
  const names = new Intl.DisplayNames(["en"], { type: "region", fallback: "none" });
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
  const omitted = new Set(["EU", "EZ", "UN", "XA", "XB", "ZZ"]);
  const countries: Country[] = [];
  for (const first of alphabet) {
    for (const last of alphabet) {
      const code = first + last;
      if (omitted.has(code)) continue;
      const name = names.of(code);
      if (name) countries.push({ code, name });
    }
  }
  countryList = countries.sort((left, right) => left.name.localeCompare(right.name, "en"));
  return countryList;
}
