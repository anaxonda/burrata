/** iOS older than 15.4 has no `structuredClone`; the web client only clones plain JSON data. */
if (typeof globalThis.structuredClone !== "function") {
  globalThis.structuredClone = <T>(value: T): T => JSON.parse(JSON.stringify(value)) as T;
}
