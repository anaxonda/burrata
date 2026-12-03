#!/usr/bin/env bash
set -Eeuo pipefail
if [[ "${BURRATA_PULSE_PREFLIGHT_ADMITTED:-}" != 1 ]]; then
  printf '%s\n' '{"phase":"activation-held","installed":false}'
  exit 1
fi
export LC_ALL=C
umask 077
# Bound emitted plan files separately. Snapshot indexes are larger than logs.
stage=container-identity
trap 'status=$?; printf "JAMMY_CLOSURE_FAILURE stage=%s exit=%s\n" "$stage" "$status" >&2; exit "$status"' ERR
. /etc/os-release
[[ "$ID" == ubuntu && "$VERSION_ID" == 22.04 && "$(dpkg --print-architecture)" == amd64 ]]
[[ -r /ubuntu-ca.crt && -r /usr/share/keyrings/ubuntu-archive-keyring.gpg ]]
cd /pins
sha256sum --strict -c PAYLOAD.SHA256
stage=initial-dpkg
mkdir -p /scratch/{lists/partial,cache/archives/partial,logs}
inventory() {
  dpkg-query -W -f '${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\n' |
    awk -F '\t' 'NF!=4 || $4!="ii " { bad=1 } { print $1 "\t" $2 "\t" $3 } END { exit bad }' |
    sort
}
inventory > /scratch/initial.tsv
cmp /pins/base-dpkg.tsv /scratch/initial.tsv
[[ -z "$(dpkg --audit)" ]]
sha256sum /scratch/initial.tsv /var/lib/dpkg/status
status_sha=$(sha256sum /var/lib/dpkg/status)

stage=signed-snapshot
snapshot=https://snapshot.ubuntu.com/ubuntu/20261201T000000Z
sources=/scratch/frozen.list
printf 'deb [arch=amd64 signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg check-valid-until=no] %s %s main universe\n' \
  "$snapshot" jammy "$snapshot" jammy-updates "$snapshot" jammy-security > "$sources"
printf 'Dir::Etc::Parts "-";\nDir::Etc::Main "-";\n' > /scratch/closure-apt.conf
export APT_CONFIG=/scratch/closure-apt.conf
apt_opts=(-o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=-
          -o Dir::State::lists=/scratch/lists -o Dir::Cache=/scratch/cache
          -o APT::Sandbox::User=root -o Dir::Log=/scratch/logs
          -o Acquire::https::CAInfo=/ubuntu-ca.crt -o Acquire::Retries=0)
timeout --kill-after=10s 240s apt-get "${apt_opts[@]}" -o Acquire::Retries=2 \
  -o APT::Update::Error-Mode=any update > /scratch/logs/update.log 2>&1
for pocket in jammy jammy-updates jammy-security; do
  expected=$(awk -v p="$pocket/InRelease" '$2 == p { print $1 }' frozen-InRelease.sha256)
  [[ "$expected" =~ ^[0-9a-f]{64}$ ]]
  matches=(/scratch/lists/*_dists_"$pocket"_InRelease)
  [[ "${#matches[@]}" == 1 && -f "${matches[0]}" ]]
  printf '%s  %s\n' "$expected" "${matches[0]}" | sha256sum -c -
done

stage=exact-direct-pins
packages=()
while IFS= read -r pin; do
  [[ "$pin" =~ ^[a-z0-9][a-z0-9.+-]+=[a-zA-Z0-9.+:~_-]+$ ]]
  packages+=("$pin")
done < pulse-dependencies.txt
[[ "${#packages[@]}" == 10 ]]
stage=full-dependency-closure
apt-get "${apt_opts[@]}" --simulate --no-remove --no-install-recommends install "${packages[@]}" |
  cat > /scratch/apt-plan
if grep -Eq '^(Remv|Purg) |^Inst [^ ]+ \[' /scratch/apt-plan; then false; fi
[[ "$(grep -c '^Inst ' /scratch/apt-plan)" -le 256 ]]
stage=uri-projection
apt-get "${apt_opts[@]}" --yes --download-only --print-uris --no-remove --no-install-recommends \
  install "${packages[@]}" > /scratch/apt-uris
[[ -s /scratch/apt-uris ]]
[[ -z "$(find /scratch/cache/archives -maxdepth 1 -type f -name '*.deb' -print -quit)" ]]
: > /scratch/apt-records

# Each changed package/version must exist in the authenticated archive.
while IFS=' ' read -r package version; do
  name=${package%:amd64}
  [[ "$name" =~ ^[a-z0-9][a-z0-9.+-]+$ && -n "$version" ]]
  apt-cache "${apt_opts[@]}" show "$package=$version" |
    awk '/^(Package|Version|Architecture|Filename|SHA256|Size): / || /^$/' >> /scratch/apt-records
  listing=$(apt-cache "${apt_opts[@]}" madison "$package")
  awk -F '|' -v wanted="$version" '
    { gsub(/^[[:space:]]+|[[:space:]]+$/, "", $2) }
    $2==wanted && index($3,"https://snapshot.ubuntu.com/ubuntu/20261201T000000Z") { found=1 }
    END {exit !found}
  ' <<< "$listing"
done < <(awk '/^Inst / {
  name=$2
  if (match($0, /\([^[:space:])]+/)) print name, substr($0,RSTART+1,RLENGTH-1)
  else print name, "INVALID"
}' /scratch/apt-plan)
sha256sum /scratch/apt-plan
stage=unchanged-dpkg
inventory > /scratch/final.tsv
cmp /scratch/initial.tsv /scratch/final.tsv
[[ "$(sha256sum /var/lib/dpkg/status)" == "$status_sha" ]]
total=0
for file in apt-plan apt-uris apt-records; do
  total=$((total + $(wc -c < "/scratch/$file")))
done
[[ "$total" -le 130000 ]]
for file in apt-plan apt-uris apt-records; do
  printf 'BEGIN %s\n' "$file"
  cat "/scratch/$file"
  printf 'END %s\n' "$file"
done
sha256sum /scratch/{apt-plan,apt-uris,apt-records}
printf '%s\n' '{"phase":"signed-plan-captured","installed":false}'
