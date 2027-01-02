# Third-party notices

This release bundles the following pinned tools. Exact versions, URLs, and archive checksums are in `locked-tools.json`; platform-specific binary/source checksums are in each `LOCKED_TOOLS-*.json` and `THIRD_PARTY_SOURCES.md`.

- Node.js 24.21.0 — MIT; the upstream `LICENSE` file is bundled beside the runtime.
- yt-dlp nightly 2026.10.10.233141 — the core source is Unlicense; the PyInstaller binary also contains GPLv3+ code and other third-party components. The matching source commit's `LICENSE` and `THIRD_PARTY_LICENSES.txt` are bundled.
- FFmpeg/ffprobe 8.1.3 — GPL-3.0-or-later build from the same SHA-256-pinned FFmpeg source on macOS, Linux, and Windows. Every target statically includes LAME 3.100 and Opus 1.6.1, enables zlib (pinned static zlib 1.3.2 on Linux/Windows and the macOS SDK zlib on Apple Silicon), and uses the shared locked feature profile for broad built-in audio decoding, common containers, PNG artwork, metadata, and chapters. TLS uses Apple Secure Transport on macOS, static OpenSSL 3.5.9 on Linux, and Windows Schannel on Windows. The matching FFmpeg/dependency source archives, upstream licenses, target build scripts, lock file, configuration, and source hashes accompany each target bundle. Windows binaries are built with the pinned-in-workflow MSYS2 MINGW64 toolchain; Linux and macOS use native toolchains. See `FFMPEG_LICENSE.txt`, `FFMPEG_BUILD_INFO.txt`, `FFMPEG_BUILD_CONFIGURATION.json`, `MEDIA_SOURCE_INVENTORY.json`, `build-recipe/`, and `THIRD_PARTY_SOURCES.md` for the exact build records.
- LAME 3.100 — LGPL-2.0-or-later; its source archive and upstream license accompany all media-tool bundles.
- Opus 1.6.1 — BSD-3-Clause; its source archive and upstream license accompany all media-tool bundles.
- zlib 1.3.2 — zlib License; its source archive and license accompany Linux and Windows media-tool bundles. macOS uses the system SDK zlib.
- OpenSSL 3.5.9 — Apache-2.0; statically linked into Linux FFmpeg/ffprobe, with its matching source archive and license bundled. Windows and macOS use their native TLS backends.
- Chromaprint/fpcalc 1.5.1 — official pinned upstream fpcalc assets are used on all three targets, with archive and extracted-binary hashes verified. Each platform tool bundle also carries the matching Chromaprint source archive, its upstream `LICENSE.md`, and the locally pinned LGPL-2.1 text.
- BgUtils POT Provider 2.0.2 — provider server and matching yt-dlp plugin from commit `26475e9d3665b972c4aeb83b4dbaafcf64b88438`; source and package lock files are retained in the resource bundle. Its plugin download is attached as a separately checksummed release asset.
- stream-download 0.24.4 — MIT OR Apache-2.0; the native application links the checked-in library with Burrata's sparse-seek gap-selection and pending-request cancellation patches. The supporting downloads contain `stream-download-0.24.4-burrata-patched.tar.gz`, both upstream license texts (`STREAM_DOWNLOAD_LICENSE_MIT.txt` and `STREAM_DOWNLOAD_LICENSE_APACHE.txt`) and `STREAM_DOWNLOAD_PATCHES.md`. `THIRD_PARTY_SOURCES.md` records the upstream package checksum and the exact patched archive checksum.

The Burrata source tree is distributed under GPL-3.0-or-later. See `THIRD_PARTY_SOURCES.md` for vendored native source inventory. Browser companion packages retain their own manifest and licensing metadata; Firefox is signed by AMO as unlisted and Chromium is supplied as a ZIP.

## Beat This! small0

Bundled float model from [Beat This!](https://github.com/CPJKU/beat_this), JKU Linz. Inference uses tract 0.23.12 (MIT or Apache-2.0).

MIT License

Copyright (c) 2024 Institute of Computational Perception, JKU Linz, Austria

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Interface fonts

Bundled with the app under the SIL Open Font License, Version 1.1, subset to Latin, Greek, Cyrillic and Vietnamese where the font has them (`scripts/dev/subset-fonts.py`).

- Inter 4.1 — Copyright (c) 2016 The Inter Project Authors (https://github.com/rsms/inter).
- Atkinson Hyperlegible Next (commit 7925f50f649b) — Copyright 2020-2024 The Atkinson Hyperlegible Next Project Authors (https://github.com/googlefonts/atkinson-hyperlegible-next).

```text
-----------------------------------------------------------
SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007
-----------------------------------------------------------

PREAMBLE
The goals of the Open Font License (OFL) are to stimulate worldwide
development of collaborative font projects, to support the font creation
efforts of academic and linguistic communities, and to provide a free and
open framework in which fonts may be shared and improved in partnership
with others.

The OFL allows the licensed fonts to be used, studied, modified and
redistributed freely as long as they are not sold by themselves. The
fonts, including any derivative works, can be bundled, embedded,
redistributed and/or sold with any software provided that any reserved
names are not used by derivative works. The fonts and derivatives,
however, cannot be released under any other type of license. The
requirement for fonts to remain under this license does not apply
to any document created using the fonts or their derivatives.

DEFINITIONS
"Font Software" refers to the set of files released by the Copyright
Holder(s) under this license and clearly marked as such. This may
include source files, build scripts and documentation.

"Reserved Font Name" refers to any names specified as such after the
copyright statement(s).

"Original Version" refers to the collection of Font Software components as
distributed by the Copyright Holder(s).

"Modified Version" refers to any derivative made by adding to, deleting,
or substituting -- in part or in whole -- any of the components of the
Original Version, by changing formats or by porting the Font Software to a
new environment.

"Author" refers to any designer, engineer, programmer, technical
writer or other person who contributed to the Font Software.

PERMISSION AND CONDITIONS
Permission is hereby granted, free of charge, to any person obtaining
a copy of the Font Software, to use, study, copy, merge, embed, modify,
redistribute, and sell modified and unmodified copies of the Font
Software, subject to the following conditions:

1) Neither the Font Software nor any of its individual components,
in Original or Modified Versions, may be sold by itself.

2) Original or Modified Versions of the Font Software may be bundled,
redistributed and/or sold with any software, provided that each copy
contains the above copyright notice and this license. These can be
included either as stand-alone text files, human-readable headers or
in the appropriate machine-readable metadata fields within text or
binary files as long as those fields can be easily viewed by the user.

3) No Modified Version of the Font Software may use the Reserved Font
Name(s) unless explicit written permission is granted by the corresponding
Copyright Holder. This restriction only applies to the primary font name as
presented to the users.

4) The name(s) of the Copyright Holder(s) or the Author(s) of the Font
Software shall not be used to promote, endorse or advertise any
Modified Version, except to acknowledge the contribution(s) of the
Copyright Holder(s) and the Author(s) or with their explicit written
permission.

5) The Font Software, modified or unmodified, in part or in whole,
must be distributed entirely under this license, and must not be
distributed under any other license. The requirement for fonts to
remain under this license does not apply to any document created
using the Font Software.

TERMINATION
This license becomes null and void if any of the above conditions are
not met.

DISCLAIMER
THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT
OF COPYRIGHT, PATENT, TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL THE
COPYRIGHT HOLDER BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
INCLUDING ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL
DAMAGES, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM
OTHER DEALINGS IN THE FONT SOFTWARE.
```
