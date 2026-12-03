# Source only from the held package launcher. Production constants cannot be overridden.
EXPANSION_BYTES=4294967296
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
  /usr/sbin/mkfs.ext4 -q -F -b 4096 -N 14336 "$disk"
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
