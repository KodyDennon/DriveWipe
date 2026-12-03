# Drive Cloning

Cloning is part of DriveWipe's optional **drive tools**, which are not in the
release builds: DriveWipe ships as an erasure tool. Build them in with the
`drive-tools` feature:

```bash
cargo build --release --package drivewipe-cli --features drive-tools
```

That adds the `clone` and `partition` commands, and the Drive Clone and
Partition Manager screens in the terminal and desktop interfaces.

DriveWipe clones in three modes: block-level, partition-aware, and image.

## Block-Level Clone

Copies every sector from source to target.

```bash
sudo drivewipe clone -s /dev/sda -t /dev/sdb --mode block
```

- Sector-by-sector copy, verified afterwards with BLAKE3
- Copies up to the smaller of the two capacities
- Live progress with throughput

## Partition-Aware Clone

Reads the source partition table and copies each partition, skipping
unallocated space.

```bash
sudo drivewipe clone -s /dev/sda -t /dev/sdb --mode partition
```

- Copies the partition table (GPT or MBR) first, then each partition's data
- Skips unallocated space between partitions
- Warns about and skips partitions that do not fit on the target
- Falls back to a block clone if the partition table cannot be parsed

## Images

`--mode image` writes an image file when the target is a `.dwc` path or does
not exist yet, and restores an image when the target is an existing device.

```bash
# Create an image, compressed with zstd
sudo drivewipe clone -s /dev/sda -t backup.dwc --mode image --compress

# Create an encrypted image (you are asked for the password twice)
sudo drivewipe clone -s /dev/sda -t backup.dwc --mode image --compress --encrypt

# Restore an image onto a drive (pass --encrypt to be asked for its password)
sudo drivewipe clone -s backup.dwc -t /dev/sdb --mode image --encrypt
```

The password is asked for at the terminal rather than taken as an argument, so
it stays out of shell history and the process list. Asking for encryption
without a password is an error; DriveWipe never falls back to a plaintext image.

Encrypted images use AES-256-CTR with a key derived from the password by
Argon2id (64 MiB, 3 passes). A random salt and nonce are stored in the image
header. The encryption is not authenticated: it keeps the contents private, but
does not detect an image that was altered.

## Image Format

DriveWipe images (`.dwc`) are:

- **Magic bytes**: `DWCLONE\x01` (8 bytes)
- **Header**: JSON metadata (source model, serial and capacity, chunk count,
  compression, encryption salt and nonce)
- **Data chunks**: length-prefixed, optionally compressed (zstd) and encrypted

## Safety

- DriveWipe refuses to write to the drive the running system booted from
- Source and target cannot be the same
- Everything on the target drive is overwritten
- A confirmation prompt is shown before writing begins

## Terminal and Desktop Interfaces

With the drive tools built in, both interfaces have a Drive Clone screen on the
main menu: pick the source and target from the drive list, choose a mode, and
start. The desktop interface clones block-level only.
