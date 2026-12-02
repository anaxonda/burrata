#!/usr/bin/env bash
set -euo pipefail
umask 077
held="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
[[ "$#" == 3 ]]
stage="$1"
product_dir="$2"
pins="$3"
mkdir -p "$stage/input/scripts/release"
cp "$held"/runtime/*.py "$stage/input/"
cp "$held/actor.py" "$stage/input/exact_b_escape_actor.py"
cp "$held/named-actor.py" "$stage/input/track_b_observe_actor.py"
cp "$held"/{stopped.py,db_snapshot.py,intake.py,downloads_receipt.py,panel_evidence.py,bootstrap_evidence.py,portable_hash.py,atspi_cache.py,mounted_imports.py} "$stage/input/"
cp "$held/runtime/f58_readiness_driver.review.py" "$stage/input/bootstrap.py"
cp "$held/runtime/f58_readiness_checkpoint.review.py" "$stage/input/f58_packaged_track_checkpoint.py"
cp "$held/runtime/f58_readiness_track_info.review.py" "$stage/input/track-info.py"
cp "$held/runtime/f58_ownership_repair_capture.review.py" "$stage/input/exact_b_xwayland_owned_capture.py"
mkdir "$stage/input/track-seed"
cp "$held/seed/mcp-expectations.json" "$stage/input/track-seed/"
cp "$pins" "$stage/input/package-pins.json"
ocr_data="$(dpkg-query -L tesseract-ocr-eng | awk '/\/eng\.traineddata$/ {print}')"
[[ "$ocr_data" == /usr/share/tesseract-ocr/*/tessdata/eng.traineddata && "$ocr_data" != *$'\n'* ]]
sha256sum -- /usr/bin/tesseract "$ocr_data" > "$stage/input/ocr.sha256"
printf 'exact\n' > "$stage/input/mode"
printf 'normal\n' > "$stage/input/fixture-startup"
touch "$stage/input/route-preselected"
git -C "$product_dir" show HEAD:scripts/release/smoke-installed.py |
  sed 's/ channels=2 norewinds=1"/ channels=2"/' > "$stage/input/scripts/release/smoke.py"
printf 'fixture:x:%s:%s:Fixture:/state/home:/usr/bin/bash\n' "$(id -u)" "$(id -g)" > "$stage/input/passwd"
printf 'fixture:x:%s:\n' "$(id -g)" > "$stage/input/group"
