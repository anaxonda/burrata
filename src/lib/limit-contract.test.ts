/**
 * Contract: a page size the UI sends must never exceed the maximum the shared tool accepts.
 *
 * The desktop commands call the same shared handlers the web transport reaches, so a `limit` above the
 * tool's own maximum turns into a toast ("limit 500 is above the maximum 200"). The maximum of every tool
 * is the `maximum` of its `limit` (or `pageSize`) property in commands.json: the one place a cap is written.
 * This test reads every `call("command", { ... limit: N ... })` in the UI sources, resolves N when it is a
 * number, a named constant of the same file or a `Math.min` of those, and compares it with that maximum.
 */
// @ts-expect-error The app's TypeScript config carries no Node types; this runs in Node.
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
// @ts-expect-error The app's TypeScript config carries no Node types; this runs in Node.
import { join } from "node:path";
const nodeEnv = (globalThis as unknown as { process: { env: Record<string, string | undefined> } }).process.env;
import { describe, expect, it } from "vitest";
import commands from "../../crates/burrata-service/data/commands.json";
import { toolFor } from "./http-commands";

type Schema = { properties?: Record<string, { maximum?: number }> };
const SCHEMAS = new Map<string, Schema>((commands as { name: string; inputSchema: Schema }[]).map((c) => [c.name, c.inputSchema]));
const PAGE_KEYS = ["limit", "pageSize"] as const;

/** The tools the desktop calls under a name that is not the web mapping (the command is its own tool). */
function toolOf(command: string): string | undefined {
  return toolFor(command)?.tool ?? (SCHEMAS.has(command) ? command : undefined);
}

function sources(dir: string, out: string[] = []): string[] {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) sources(path, out);
    else if (/\.(svelte|ts)$/.test(name) && !/\.test\.ts$/.test(name) && !/fixtures/.test(name)) out.push(path);
  }
  return out;
}

function constantsOf(text: string): Map<string, number> {
  const found = new Map<string, number>();
  for (const match of text.matchAll(/\b([A-Za-z_$][\w$]*)\s*(?::\s*number)?\s*=\s*(\d[\d_]*)\b(?!\s*[.\w])/g)) found.set(match[1], Number(match[2].replace(/_/g, "")));
  return found;
}

function evaluate(expression: string, constants: Map<string, number>): number | undefined {
  const text = expression.trim();
  if (/^\d[\d_]*$/.test(text)) return Number(text.replace(/_/g, ""));
  if (constants.has(text)) return constants.get(text);
  const min = /^Math\.min\((.*)\)$/s.exec(text);
  if (min) {
    const known = splitArguments(min[1]).map((part) => evaluate(part, constants)).filter((value): value is number => value !== undefined);
    return known.length ? Math.min(...known) : undefined;
  }
  return undefined;
}

function splitArguments(text: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let start = 0;
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if ("([{".includes(char)) depth += 1;
    else if (")]}".includes(char)) depth -= 1;
    else if (char === "," && depth === 0) {
      parts.push(text.slice(start, index));
      start = index + 1;
    }
  }
  parts.push(text.slice(start));
  return parts;
}

interface Use { file: string; command: string; key: string; value: number }

function pageSizesSent(): Use[] {
  const uses: Use[] = [];
  for (const file of sources("src")) {
    const text = readFileSync(file, "utf8");
    const constants = constantsOf(text);
    const calls = [...text.matchAll(/\b(?:call|callTool|read|invoke)(?:<[^()]*?>)?\(\s*["']([a-z][a-z0-9_]*)["']/g)];
    calls.forEach((match, index) => {
      const start = (match.index ?? 0) + match[0].length;
      const end = Math.min(calls[index + 1]?.index ?? text.length, start + 600);
      const window = text.slice(start, end);
      for (const key of PAGE_KEYS) {
        for (const found of window.matchAll(new RegExp(`\\b${key}\\s*:\\s*([^,}\\n]+)`, "g"))) {
          const value = evaluate(found[1], constants);
          if (value !== undefined) uses.push({ file, command: match[1], key, value });
        }
      }
    });
  }
  return uses;
}

describe("page sizes the UI sends stay within the shared tools' maximum", () => {
  const uses = pageSizesSent();

  it("finds the call sites it is meant to check", () => {
    if (nodeEnv.LIMIT_DEBUG) writeFileSync(nodeEnv.LIMIT_DEBUG, uses.map((u) => `${u.file} ${u.command} ${toolOf(u.command)} ${u.key} ${u.value} max=${SCHEMAS.get(toolOf(u.command) ?? "")?.properties?.[u.key]?.maximum}`).join("\n"));
    expect(uses.length).toBeGreaterThan(10);
  });

  it("never asks for more rows than the tool accepts", () => {
    const over: string[] = [];
    for (const use of uses) {
      const tool = toolOf(use.command);
      const maximum = tool ? SCHEMAS.get(tool)?.properties?.[use.key]?.maximum : undefined;
      if (tool && maximum !== undefined && use.value > maximum) {
        over.push(`${use.file}: ${use.command} (${tool}): ${use.key} ${use.value} is above the maximum ${maximum}`);
      }
    }
    expect(over).toEqual([]);
  });
});
