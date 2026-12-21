#!/usr/bin/env python3
"""Fail if a release APK lost a Kotlin method that Rust calls by name over JNI.

R8 cannot see those calls, so it strips or renames the methods unless a keep rule covers them. The expected
list is derived from the Rust sources (android-shell/src and crates/), so a new call site is checked without
editing this script. Anything the derivation cannot read is an error rather than a silent gap.

usage: check-apk-jni.py APK --dexdump PATH
"""
import argparse
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
SOURCE_DIRS = ("android-shell/src", "crates")
CLASS_NAME = re.compile(r"org[./]burrata[./]discovery[./][A-Z]\w*")
LEXEME = re.compile(
    r'(?P<comment>//[^\n]*|/\*.*?\*/)'
    r'|(?P<raw>\bb?r(?P<hashes>#*)".*?"(?P=hashes))'
    r'|(?P<string>b?"(?:\\.|[^"\\])*")'
    r"|(?P<char>b?'(?:\\[^']+|[^\\'])')",
    re.S,
)
# call_class is the one function that reaches JNI; its own definition is in this file.
PRIMITIVE = "call_class"


def lex(source):
    """Code with comments removed and every string replaced by "<index>", plus the strings."""
    strings = []

    def swap(match):
        if match["comment"]:
            return " "
        if match["char"]:
            return "' '"
        text = match["raw"] or match["string"]
        strings.append(text[text.index('"') + 1:text.rindex('"')])
        return f'"{len(strings) - 1}"'

    return LEXEME.sub(swap, source), strings


def closing(code, opening):
    depth = 0
    for index in range(opening, len(code)):
        depth += {"(": 1, "{": 1, "[": 1, ")": -1, "}": -1, "]": -1}.get(code[index], 0)
        if depth == 0:
            return index
    raise ValueError("unbalanced brackets in Rust source")


def arguments(code, opening):
    parts, depth, start = [], 0, opening + 1
    end = closing(code, opening)
    for index in range(start, end):
        depth += {"(": 1, "{": 1, "[": 1, "<": 0, ")": -1, "}": -1, "]": -1}.get(code[index], 0)
        if code[index] == "," and depth == 0:
            parts.append(code[start:index].strip())
            start = index + 1
    parts.append(code[start:end].strip())
    return [part for part in parts if part]


def functions(code):
    """(name, parameter names, body start, body end) of every function with a body."""
    for match in re.finditer(r"\bfn\s+(\w+)\s*(?:<[^>(]*>)?\s*\(", code):
        opening = match.end() - 1
        after = closing(code, opening) + 1
        body = re.compile(r"[{;]").search(code, after)
        if body and body[0] == "{":
            params = [part.split(":")[0].strip() for part in arguments(code, opening)]
            yield match[1], params, body.start(), closing(code, body.start())


def call_sites(sources):
    """Set of (dotted class, method) from {path: Rust source}; raises ValueError when it cannot tell."""
    sites, mentioned = set(), set()
    for path, source in sorted(sources.items()):
        if PRIMITIVE not in source and "call_static_method" not in source and not CLASS_NAME.search(source):
            continue
        code, strings = lex(source)
        mentioned.update(name.replace("/", ".") for text in strings for name in CLASS_NAME.findall(text))

        def literal(expression):
            match = re.fullmatch(r'&?"(\d+)"', expression)
            return strings[int(match[1])] if match else None

        constants = {m[1]: strings[int(m[2])] for m in re.finditer(r'\bconst\s+(\w+)\s*:[^=;]*=\s*"(\d+)"', code)}
        bodies = list(functions(code))
        if "call_static_method" in code and not any(name == PRIMITIVE for name, *_ in bodies):
            raise ValueError(f"{path}: call_static_method outside {PRIMITIVE}; teach this check about it")

        def calls(name):
            for match in re.finditer(rf"(?<![\w.])(?<!fn ){name}\s*\(", code):
                yield match.start(), arguments(code, match.end() - 1)

        def enclosing(position):
            inside = [f for f in bodies if f[2] < position < f[3]]
            return max(inside, key=lambda f: f[2]) if inside else None

        # A wrapper passes its own method parameter on. Follow wrappers of wrappers until nothing changes.
        wrappers, pending = {}, [PRIMITIVE]
        while pending:
            name = pending.pop()
            for position, args in calls(name):
                if name == PRIMITIVE:
                    if len(args) < 2:
                        raise ValueError(f"{path}: unreadable {PRIMITIVE} call")
                    owner = literal(args[0]) or constants.get(args[0])
                    method = args[1]
                else:
                    owner, method = wrappers[name], args[0] if args else ""
                if owner is None or not CLASS_NAME.fullmatch(owner):
                    raise ValueError(f"{path}: cannot read the class of a {name} call")
                if literal(method) is not None:
                    sites.add((owner.replace("/", "."), literal(method)))
                    continue
                function = enclosing(position)
                if not function or not function[1] or method != function[1][0 if function[0] != PRIMITIVE else 1]:
                    raise ValueError(f"{path}: cannot read the method name of a {name} call: {method!r}")
                wrapper = function[0]
                if wrappers.setdefault(wrapper, owner) != owner:
                    raise ValueError(f"{path}: {wrapper} forwards to two classes")
                if wrappers[wrapper] == owner and wrapper not in pending and wrapper != name:
                    pending.append(wrapper)
    if not sites:
        raise ValueError("found no JNI call sites")
    unread = mentioned - {owner for owner, _ in sites}
    if unread:
        raise ValueError(f"classes named in Rust with no call site found: {', '.join(sorted(unread))}")
    return sites


def read_sources(root=ROOT):
    return {
        str(path.relative_to(root)): path.read_text(encoding="utf-8")
        for directory in SOURCE_DIRS
        for path in (root / directory).rglob("*.rs")
        if "target" not in path.relative_to(root).parts
    }


def static_methods(lines):
    """Set of (dotted class, method) for the static methods `dexdump` says the dex files define."""
    found, owner, name = set(), None, None
    for line in lines:
        if match := re.match(r"\s*Class descriptor\s*:\s*'L([^']+);'", line):
            owner, name = match[1].replace("/", "."), None
        elif match := re.match(r"\s*name\s*:\s*'([^']+)'", line):
            name = match[1]
        elif (match := re.match(r"\s*access\s*:\s*0x[0-9a-f]+\s*\((.*)\)", line)) and name:
            if "STATIC" in match[1].split():
                found.add((owner, name))
            name = None
    return found


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("apk")
    parser.add_argument("--dexdump", required=True)
    args = parser.parse_args(argv)
    try:
        expected = call_sites(read_sources())
    except ValueError as error:
        print(f"check-apk-jni: {error}", file=sys.stderr)
        return 1
    with subprocess.Popen([args.dexdump, args.apk], stdout=subprocess.PIPE, text=True, errors="replace") as dump:
        present = static_methods(dump.stdout)
    if dump.returncode:
        print(f"check-apk-jni: dexdump failed with status {dump.returncode}", file=sys.stderr)
        return 1
    missing = sorted(expected - present)
    for owner, method in missing:
        print(f"check-apk-jni: missing {owner}.{method}", file=sys.stderr)
    print(f"check-apk-jni: {len(expected) - len(missing)} of {len(expected)} JNI methods present in {args.apk}")
    return 1 if missing else 0


if __name__ == "__main__":
    sys.exit(main())
