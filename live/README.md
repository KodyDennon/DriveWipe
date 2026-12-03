# DriveWipe Live USB

Bootable live USB image and PXE network boot environment for running DriveWipe without installing an OS. Wipe any drive — including the boot drive — in a purpose-built data sanitization environment.

## Overview

Based on Alpine Linux 3.21 with its LTS kernel. The whole system is loaded
into RAM, so the boot media can be removed once it is up, and it boots straight
into the DriveWipe TUI with full hardware access.

The ISO boots on BIOS machines and on UEFI machines with legacy boot (CSM)
enabled. Native UEFI and Secure Boot arrive with the planned move to a Debian
base (see the [roadmap](../docs/ROADMAP.md)).

## Building

```bash
# Via xtask (preferred)
cargo xtask live-build

# Or directly
./scripts/build-live.sh
```

Requirements (x86_64 Linux host):
- Docker, to build the kernel module and the root filesystem
- `xorriso`, `cpio`, `zstd`, and `isolinux`/`syslinux` (for `isohybrid`)
- `qemu-system-x86_64`, which boot-tests the ISO before the build succeeds
- The Rust `x86_64-unknown-linux-musl` target

No root privileges are needed. Set `SKIP_KERNEL_MODULE=1` to build without
the kernel module.

The build fails unless the image boots in QEMU: `scripts/test-iso.sh` checks
the boot record, runs a self-test inside the live system with a SATA and an
NVMe disk attached, then boots the normal entry and checks the TUI draws.

Outputs: `drivewipe-live.iso`, `output/vmlinuz` and `output/initramfs.img`
(the same kernel and initramfs, for PXE), and `drivewipe-live-v<version>-pxe.tar.gz`.

## Directory Structure

```
live/
  alpine-config/
    init-script.sh       # Start script: loads drivers, module, unfreezes, launches TUI
  pxe/                   # PXE network boot infrastructure
    dnsmasq.conf         # DHCP + TFTP server configuration
    ipxe/boot.ipxe       # iPXE auto-boot script
    ipxe/menu.ipxe       # iPXE interactive menu
    README.md            # PXE setup guide
scripts/
  build-live.sh          # Builds the binary, module and root filesystem
  build-iso.sh           # Packs the initramfs, boot menu and ISO
  test-iso.sh            # Boot test
```

## Boot Flow

1. isolinux shows the boot menu (normal, safe mode, serial console, self-test)
2. The kernel unpacks the initramfs, which is the whole root filesystem
3. `/init` mounts the pseudo-filesystems, loads the storage drivers and
   creates the `/etc/drivewipe-live` marker
4. `init-script.sh` (installed as `/etc/local.d/drivewipe.start`) runs:
   - Loads the DriveWipe kernel module (`drivewipe.ko`) if the image has one
   - Loads all storage drivers (AHCI, NVMe, USB, SCSI, RAID controllers)
   - Counts the drives it can see
   - Detects frozen SATA drives and runs a suspend/resume cycle to unfreeze them
   - Brings up the network, by DHCP where no PXE address was given
5. The DriveWipe TUI opens in live mode
6. On exit, it drops to a root shell

The normal entry runs the TUI on the screen and mirrors kernel messages to the
first serial port; the serial entry runs the TUI on the serial port.

## Live TUI Features

When running in live mode, the TUI adds four additional screens:

| Screen | Key Actions |
|---|---|
| **Live Dashboard** | System overview, quick navigation (1/2/3) |
| **HPA/DCO Manager** | Detect (d), Remove HPA (r), Restore DCO (R), Freeze DCO (F) |
| **ATA Security Manager** | View security state, Unfreeze all drives (u) |
| **Kernel Module Status** | Module version, capabilities, Refresh (r) |

## Included Drivers

- AHCI (SATA controllers)
- NVMe
- USB storage (UAS + mass storage)
- SCSI
- virtio-blk (for VM testing)
- MegaRAID SAS, Adaptec AACRAID, MPT3SAS (enterprise RAID)

## Kernel Module

The custom kernel module (`kernel/drivewipe/`) provides:
- Direct ATA command passthrough (bypasses SCSI translation)
- Direct NVMe admin command passthrough
- HPA/DCO detection and removal
- DMA-coherent zero-copy I/O
- ATA security state querying

Falls back to SG_IO userspace commands when the module is unavailable.

## Available Artifacts

| Artifact | Filename | Description |
|---|---|---|
| **ISO Image** | `drivewipe-live-v<version>.iso` | Write to USB with Rufus or `dd`. |
| **PXE Network** | `drivewipe-live-v<version>-pxe.tar.gz` | Kernel, initramfs and iPXE scripts for network boot. |

Each release's GitHub page attaches both.

## Memory

The initramfs is about 220 MB compressed and is unpacked into RAM, so a
machine needs at least 2 GB of memory to boot it.

## PXE Network Boot

For wiping entire racks without USB drives, use the PXE archive:

1. **Extract** to your TFTP root (e.g., `/var/lib/tftpboot`).
2. **Configure** your DHCP/TFTP server using the included `dnsmasq.conf`.
3. **Boot** clients from the network through iPXE.

See [live/pxe/README.md](pxe/README.md) for full setup.
