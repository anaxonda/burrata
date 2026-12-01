#!/usr/bin/env python3
"""Require a new companion version when its release-tagged source changes."""
import argparse
import json
import re
import subprocess
import sys
from pathlib import Path


def git(*args):
    return subprocess.run(['git', *args], check=True, capture_output=True, text=True).stdout


def version(value):
    if not isinstance(value, str) or not re.fullmatch(r'\d+(?:\.\d+){0,3}', value):
        raise ValueError(f'invalid extension version: {value!r}')
    return tuple(int(part) for part in value.split('.'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--release-tag', help='Compare this checked-out release against its predecessor')
    args = parser.parse_args()
    tags = git('tag', '--merged', 'HEAD', '--list', 'v[0-9]*', '--sort=-version:refname').splitlines()
    if args.release_tag:
        if args.release_tag not in tags or git('rev-parse', f'refs/tags/{args.release_tag}^{{commit}}').strip() != git('rev-parse', 'HEAD').strip():
            raise ValueError('release tag must point at the checked-out source')
        tags = tags[tags.index(args.release_tag) + 1:]
    if not tags:
        raise ValueError('no reachable release tag; fetch complete history and tags')
    tag = tags[0]
    baseline = json.loads(git('show', f'{tag}:extension/manifest.json'))['version']
    current = json.loads(Path('extension/manifest.json').read_text(encoding='utf-8'))['version']
    chromium = json.loads(Path('extension/manifest.chromium.json').read_text(encoding='utf-8'))['version']
    if version(current) != version(chromium):
        raise ValueError('Firefox and Chromium extension versions differ')
    changed = git('diff', '--name-only', tag, '--', 'extension/').strip()
    if changed and version(current) <= version(baseline):
        raise ValueError(f'extension changed since {tag}, but version {current} is not greater than {baseline}')
    print(f'Extension version {current} verified against {tag} ({baseline}).')


if __name__ == '__main__':
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        print(f'Extension version check failed: {error}', file=sys.stderr)
        sys.exit(1)
