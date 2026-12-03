# Source only from the held package launcher. Production constants cannot be overridden.
EXPANSION_BYTES=1610612736
EXPANSION_ENTRIES=16384

validate_volume_limits() {
  local blocks="$1" block_size="$2" inodes="$3"
  [[ "$blocks" =~ ^[1-9][0-9]{0,9}$ &&
     "$block_size" =~ ^[1-9][0-9]{0,5}$ &&
     "$inodes" =~ ^[1-9][0-9]{0,9}$ ]] &&
    (( blocks * block_size <= EXPANSION_BYTES && inodes <= EXPANSION_ENTRIES ))
}

mount_expansion_volume() {
  local disk="$1" target="$2"
  truncate -s "$EXPANSION_BYTES" "$disk"
  /usr/sbin/mkfs.ext4 -q -F -b 4096 -N 12288 "$disk"
  sudo mount -o loop,nosuid,nodev "$disk" "$target"
  test "$(findmnt -n -o FSTYPE --mountpoint "$target")" = ext4
  local loop backing blocks block_size inodes
  loop="$(findmnt -n -o SOURCE --mountpoint "$target")"
  [[ "$loop" =~ ^/dev/loop[0-9]+$ ]]
  backing="$(sudo losetup -n -O BACK-FILE "$loop")"
  test "$backing" = "$disk"
  read -r blocks block_size inodes < <(stat -f -c '%b %S %c' "$target")
  validate_volume_limits "$blocks" "$block_size" "$inodes"
  sudo chown "$(id -u):$(id -g)" "$target"
  chmod 700 "$target"
}

require_expansion_headroom() {
  local blocks block_size inodes
  read -r blocks block_size inodes < <(stat -f -c '%a %S %d' "$1")
  [[ "$blocks" =~ ^[1-9][0-9]{0,9}$ &&
     "$block_size" == 4096 &&
     "$inodes" =~ ^[1-9][0-9]{0,4}$ ]] &&
    (( blocks * block_size >= 1248168960 && inodes >= 10129 ))
}
