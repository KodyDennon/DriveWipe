# DriveWipe

**Cross-platform secure data sanitization and drive management tool** — NIST SP 800-88 Rev. 2 / IEEE 2883:2022 Clear and Purge techniques, verified after every wipe, with the level actually reached stated on every certificate.

DriveWipe provides military/corporate-grade drive wiping with software overwrite for HDDs, firmware-level commands for SSDs, and cryptographic erasure for self-encrypting drives. Every wipe ends in a signed report that anyone can check for tampering. Alongside sanitization it includes drive health monitoring, forensic analysis, and a bootable live environment for data sanitization labs — all in a single tool with CLI, TUI, and GUI interfaces.

---

## Why DriveWipe?

- **27 wipe methods** — software, firmware, and hybrid — covering every drive type
- **Live environment** — boot from USB or PXE network to wipe any drive, including the boot drive
- **Direct hardware access** — custom kernel module for ATA/NVMe passthrough, HPA/DCO manipulation, and DMA I/O
- **Full forensic toolkit** — entropy analysis, signature scanning, and formal chain-of-custody reports
- **Cross-platform** — native Linux, macOS, and Windows support with platform-specific optimizations
- **Three interfaces** — CLI for automation, TUI for interactive use, GUI for simplicity

---

## Features

### Secure Data Sanitization
- **14 software wipe methods** — Zero/One/Random fill, NIST SP 800-88 Clear, DoD 5220.22-M (3 & 7 pass), AFSSI-5020, AR 380-19, NAVSO P-5239-26, Gutmann (35 pass), HMG IS5 Baseline & Enhanced, RCMP TSSIT OPS-II, VSITR, plus custom user-defined methods
- **8 firmware wipe methods** — ATA Secure Erase (normal & enhanced), NVMe Format/Sanitize (5 modes), TCG Opal crypto erase
- **NIST SP 800-88 Purge** — picks the strongest device sanitize the drive supports (NVMe Sanitize, cryptographic erase, Opal revert, ATA Secure Erase on hard disks) and refuses drives that can only reach Clear, rather than passing an overwrite off as Purge
- **4 DriveWipe Secure methods** — Intelligent multi-phase sanitization tailored for HDD, SATA SSD, NVMe, and USB drives
- **Every firmware erase is verified** — before the drive's own sanitize runs, DriveWipe writes unique marker blocks across the surface (first, last and 1,024 between) and reads them back afterwards; a single surviving marker fails the wipe. This is IEEE 2883-style representative sampling, and it works for cryptographic erase too
- **Full read-back verification** — byte-for-byte across the whole surface for every pattern type, including random passes, which are reproduced from their AES-256-CTR seed rather than sampled. Optional per-pass verification via `--verify-each-pass`. Methods whose standard mandates verification always run it.
- **Resume capability** — auto-save state every 10 seconds, resume after interruption. A session resumes only on the same drive (serial, model and capacity must all match), and random passes resume byte-identically
- **Multi-drive parallel wipe** with live queue (add drives during active wipe)
- **Refuses before it writes** — a firmware method the drive or platform cannot run is refused before any marker or hidden-area write, so a refused wipe leaves the drive untouched
- **Signed reports** — every JSON report is signed with Ed25519; `drivewipe verify-report` detects any edit and, with `--trusted-key`, any report not signed by your organisation's key. PDF certificates name the key that signed the report. The format is open, so other tools can verify reports too ([Signed Reports](docs/user/signed-reports.md))
- **PSID revert** — factory-reset a self-encrypting drive whose owner password is unknown, using the PSID printed on its label (Linux and the live image)

### Live Environment
- **Bootable USB/ISO** — Alpine Linux-based live image (~200 MB) boots directly into DriveWipe TUI
- **PXE network boot** — wipe entire racks without USB drives; iPXE menu with Normal, Safe Mode, and Serial Console options
- **Custom kernel module** — direct ATA/NVMe command passthrough bypassing SCSI translation
- **HPA/DCO detection & removal** — find and remove hidden areas that software overwrites can't reach
- **Drive unfreezing** — automatic suspend/resume cycle to unfreeze ATA security-frozen drives
- **DMA I/O** — zero-copy DMA-coherent buffer I/O for maximum throughput

### Drive Health Monitoring
- **SMART data parsing** — ATA and NVMe health attributes
- **Pre/post wipe health snapshots** — automatic comparison with pass/fail verdict
- **Sequential read/write benchmarks** — performance baseline measurements
- **Temperature monitoring** — real-time temperature tracking during operations

### Drive Tools (optional build feature)
Cloning and partition editing are not in the release builds; DriveWipe ships as an erasure tool. Build them in with `--features drive-tools` (see [Drive Cloning](docs/user/cloning.md)).

#### Drive Cloning
- **Block-level cloning** — sector-by-sector copy between drives
- **Partition-aware cloning** — resize partitions to fit target drive
- **Image I/O** — create and restore compressed, encrypted drive images
- **Compression** — zstd for image files
- **Encryption** — AES-256-CTR with an Argon2id-derived key, password asked for at the terminal

#### Partition Management
- **GPT and MBR support** — full parsing and writing with CRC validation
- **Create, delete, resize, move** partitions with data preservation
- **Filesystem detection** — NTFS, ext4, FAT32, exFAT, XFS, Btrfs
- **Alignment enforcement** — 4K/1 MiB boundary alignment
- **Dry-run/preview mode** — preview changes before applying

### Forensic Analysis
- **Entropy analysis** — per-sector entropy calculation and heatmap generation
- **File signature scanning** — detect JPEG, PDF, DOCX, EXE, ZIP, and more
- **Statistical sampling** — random sector sampling with confidence levels
- **Hidden area detection** — HPA/DCO scanning (enhanced in live mode with real ATA probing)
- **Formal forensic reports** — timestamps, hash chains, chain-of-custody
- **Export formats** — DFXML, NSRL-compatible hash sets

### Drive Profiles
- **Manufacturer-specific profiles** — Samsung, WD, Seagate, Crucial, Intel, Kingston, and more
- **Automatic drive matching** — regex-based model detection
- **Optimized recommendations** — suggested wipe method per drive type
- **SLC cache and quirk awareness** — profile-driven performance tuning

### Infrastructure
- **Audit logging** — comprehensive JSONL audit trail for all operations
- **Report generation** — JSON and PDF certificate output
- **Desktop notifications** — cross-platform alerts on operation completion
- **Sleep prevention** — RAII-based system sleep inhibition during operations
- **Keyboard lock** — configurable unlock sequence prevents accidental input
- **Intelligent time estimates** — EMA-smoothed throughput with confidence intervals
- **Automated versioning** — git-commit-driven version bumps with LOC safety triggers

### One Binary, Three Interfaces
A single `drivewipe` binary contains all three interfaces and picks between them
from how you start it:

| You run | You get |
|---|---|
| `drivewipe` | Interactive terminal UI (ratatui) |
| `drivewipe --gui` | Desktop application (iced) |
| `drivewipe list`, `drivewipe wipe …` | Command line, for scripts and automation |
| `drivewipe-tui` / `drivewipe-gui` | Aliases; symlinks the installer creates |

Piping or redirecting falls back to the CLI, so `drivewipe | cat` and cron jobs
behave predictably. Server builds can omit the desktop interface entirely with
`--no-default-features --features pdf-report`.

---

## Quick Start

### Prerequisites

- Rust 1.94+ (2024 edition)
- Root/Administrator privileges (required for raw device access)

### Build

```bash
# Build the drivewipe binary (CLI + TUI + GUI)
cargo build --release

# Headless/server build, without the desktop interface
cargo build --release --package drivewipe-cli \
  --no-default-features --features pdf-report

# Build the live USB image (requires Docker)
cargo xtask live-build
```

### Install

One command on Linux and macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/KodyDennon/DriveWipe/main/install.sh | sh
```

It detects your platform, downloads the matching release, **verifies it against
the published SHA-256 checksum**, installs to `/usr/local/bin` (or `~/.local/bin`
without root), and adds a desktop entry. To remove it again:

```bash
curl -fsSL https://raw.githubusercontent.com/KodyDennon/DriveWipe/main/install.sh | sh -s -- --uninstall
```

Other options: `--version X.Y.Z` to pin a version, `--prefix DIR` to choose where
it goes.

Prefer to do it by hand? Download an archive from the [Releases](https://github.com/KodyDennon/DriveWipe/releases)
page — **Linux**, **macOS**, and **Windows**, x86_64 and ARM64 — and run the
bundled `install.sh`, or just put the `drivewipe` binary on your `PATH`.

*Note: DriveWipe needs **Administrator / root** privileges to reach raw disks,
though not to install.*

To build from source:

```bash
cargo install --path crates/drivewipe-cli
```

### Usage

```bash
# List available wipe methods (no privileges needed)
drivewipe methods

# List detected drives
sudo drivewipe list

# Show detailed drive info
sudo drivewipe info --device /dev/sda

# Wipe a drive (interactive confirmation)
sudo drivewipe wipe --device /dev/sda --method dod-short

# Wipe with verification
sudo drivewipe wipe --device /dev/sda --method dod-short --verify true

# Force mode (scripted use)
sudo drivewipe wipe --device /dev/sda --method zero --force --yes-i-know-what-im-doing

# Verify a wiped drive
sudo drivewipe verify --device /dev/sda --pattern zero

# Generate PDF report from JSON
drivewipe report --input session.report.json --format pdf --output certificate.pdf

# Check a report's signature (and that your organisation's key signed it)
drivewipe verify-report --input session.report.json --trusted-key 1a2b3c4d5e6f7a8b

# Show the key this installation signs reports with
drivewipe signing-key

# Factory-reset a self-encrypting drive with the PSID from its label
sudo drivewipe psid-revert --device /dev/nvme0n1

# Resume interrupted sessions
sudo drivewipe resume --list
sudo drivewipe resume --auto

# Queue multiple drives
sudo drivewipe queue add --device /dev/sda --method dod-short
sudo drivewipe queue add --device /dev/sdb --method zero
sudo drivewipe queue start --parallel 2

# Drive health check
sudo drivewipe health --device /dev/sda

# Drive profile lookup
sudo drivewipe profile --device /dev/sda

# Forensic analysis
sudo drivewipe forensic scan --device /dev/sda

# Clone a drive, and list partitions (builds with --features drive-tools only)
sudo drivewipe clone --source /dev/sda --target /dev/sdb --mode block
sudo drivewipe partition list --device /dev/sda

# Launch the terminal UI (also what a bare `sudo drivewipe` does)
sudo drivewipe --tui

# Launch the GUI
sudo drivewipe --gui
```

---

## Wipe Methods

| ID | Name | Passes | Type |
|---|---|---|---|
| `zero` | Zero Fill | 1 | Software |
| `one` | One Fill | 1 | Software |
| `random` | Random Fill (AES-256-CTR) | 1 | Software |
| `dod-short` | DoD 5220.22-M | 3 | Software |
| `dod-ece` | DoD 5220.22-M ECE | 7 | Software |
| `gutmann` | Gutmann | 35 | Software |
| `hmg-baseline` | HMG IS5 Baseline | 1 | Software |
| `hmg-enhanced` | HMG IS5 Enhanced | 3 | Software |
| `rcmp` | RCMP TSSIT OPS-II | 7 | Software |
| `nist-800-88-clear` | NIST SP 800-88 Clear | 1 | Software |
| `afssi-5020` | AFSSI-5020 (U.S. Air Force) | 3 | Software |
| `ar-380-19` | AR 380-19 (U.S. Army) | 3 | Software |
| `navso-p-5239-26` | NAVSO P-5239-26 (U.S. Navy) | 3 | Software |
| `vsitr` | VSITR (German BSI) | 7 | Software |
| `ata-erase` | ATA Secure Erase | firmware | Firmware |
| `ata-erase-enhanced` | ATA Enhanced Secure Erase | firmware | Firmware |
| `nvme-format-user` | NVMe Format (User Data Erase) | firmware | Firmware |
| `nvme-format-crypto` | NVMe Format (Cryptographic Erase) | firmware | Firmware |
| `nvme-sanitize-block` | NVMe Sanitize (Block Erase) | firmware | Firmware |
| `nvme-sanitize-crypto` | NVMe Sanitize (Cryptographic Erase) | firmware | Firmware |
| `nvme-sanitize-overwrite` | NVMe Sanitize (Overwrite) | firmware | Firmware |
| `tcg-opal` | TCG Opal Crypto Erase | firmware | Firmware |
| `drivewipe-secure-hdd` | DriveWipe Secure (HDD) | 4 | Hybrid |
| `drivewipe-secure-sata-ssd` | DriveWipe Secure (SATA SSD) | 4 | Hybrid |
| `drivewipe-secure-nvme` | DriveWipe Secure (NVMe) | 4 | Hybrid |
| `drivewipe-secure-usb` | DriveWipe Secure (USB) | 4 | Hybrid |
| `nist-800-88-purge` | NIST SP 800-88 Purge (best device sanitize available) | firmware | Firmware |

### DriveWipe Secure Methods

The DriveWipe Secure methods combine software overwrite with firmware commands for maximum assurance:

- **HDD**: Multi-pass pattern writes followed by full verification
- **SATA SSD**: ATA Secure Erase (if available) + 4-pass overwrite + TRIM + verify
- **NVMe**: NVMe Sanitize or Format (if available) + 4-pass overwrite + deallocate + verify
- **USB**: Multi-pass overwrite + TRIM where the bridge passes it through + verify (USB bridges block firmware commands)

### Sanitization levels

Every report and certificate states the NIST SP 800-88 level the wipe actually reached, how it was verified, and any notes or warnings that affected the result:

| Level | Reached by |
|---|---|
| **Purge** | A verified device sanitize: NVMe Sanitize (block, crypto or overwrite), NVMe Format with cryptographic erase, TCG Opal revert, or ATA Secure Erase on a hard disk |
| **Clear** | A verified overwrite of every addressable block, NVMe Format with user-data erase, or ATA Secure Erase on flash (whose implementations vary too much to credit as Purge) |
| **None** | Verification failed or was skipped, or a hidden area (HPA/DCO) could not be removed, so some sectors were never written |

A wipe that fails verification is reported as failed, never as a success.

---

## Architecture

```
DriveWipe/
  crates/
    drivewipe-core/    # Library — all logic, no UI
    drivewipe-cli/     # The drivewipe binary — CLI commands + mode dispatch
    drivewipe-tui/     # Terminal interface (library)
    drivewipe-gui/     # Desktop interface (library)
    drivewipe-live/    # Live environment — HPA/DCO, ATA security, DMA I/O
    xtask/             # Build automation (bump, release, live-build)
  kernel/drivewipe/    # Custom Linux kernel module (/dev/drivewipe)
  live/
    alpine-config/     # Live USB boot configuration and init scripts
    pxe/               # PXE network boot infrastructure
  profiles/            # Drive profile TOML files
  scripts/             # Build scripts (DRIVEWIPE_LIVE_VERSION=2.0.0 ./scripts/build-live.sh)
  docs/                # Documentation
```

### Core Modules

| Module | Purpose |
|---|---|
| `audit` | JSONL audit logging with date-based rotation |
| `clone` | Block-level and partition-aware drive cloning (`drive-tools` feature) |
| `config` | TOML configuration loading and management |
| `crypto` | AES-256-CTR pattern generation |
| `drive` | Drive enumeration and info gathering |
| `forensic` | Entropy analysis, signature scanning, forensic reports |
| `health` | SMART/NVMe health monitoring and benchmarks |
| `io` | Platform-specific raw device I/O (`RawDeviceIo` trait) |
| `keyboard_lock` | Input lock with configurable unlock sequence |
| `notify` | Cross-platform desktop notifications |
| `partition` | GPT/MBR parsing; partition editing with the `drive-tools` feature |
| `pattern` | Wipe pattern generation |
| `profile` | Drive manufacturer profiles and matching |
| `progress` | `ProgressEvent` channel-based progress system |
| `report` | JSON and PDF reports, Ed25519 signing and verification |
| `resume` | Crash-safe session state persistence |
| `session` | `WipeSession` orchestrator |
| `sleep_inhibit` | RAII system sleep prevention |
| `time_estimate` | EMA-smoothed time estimation with confidence intervals |
| `verify` | Read-back verification engine |
| `wipe` | Wipe method registry and implementations |

### Live Environment Crate (`drivewipe-live`)

| Module | Purpose |
|---|---|
| `capabilities` | Probe and report live environment capabilities |
| `detect` | Live environment detection (cmdline, markers, module) |
| `kernel_module` | `/dev/drivewipe` ioctl wrapper with typed methods |
| `hpa` | HPA detection & removal (kernel module + SG_IO fallback) |
| `dco` | DCO detection, restore & freeze (kernel module + SG_IO) |
| `ata_security` | ATA security state querying from IDENTIFY DEVICE |
| `unfreeze` | Suspend/resume cycle to unfreeze drives |
| `dma_io` | Zero-copy DMA I/O via kernel module |

### Kernel Module (`kernel/drivewipe/`)

| ioctl | Purpose |
|---|---|
| `DW_IOC_ATA_CMD` | Raw ATA command passthrough (bypasses SCSI) |
| `DW_IOC_NVME_CMD` | Raw NVMe admin command passthrough |
| `DW_IOC_HPA_DETECT` / `REMOVE` | READ NATIVE MAX ADDRESS / SET MAX ADDRESS |
| `DW_IOC_DCO_DETECT` / `RESTORE` / `FREEZE` | Device Configuration Overlay commands |
| `DW_IOC_DMA_IO` | Zero-copy DMA read/write |
| `DW_IOC_ATA_SEC_STATE` | Query ATA security state |
| `DW_IOC_MODULE_INFO` | Module version + capabilities bitmask |

---

## Live Environment

### USB Boot

```bash
# Build the live image
cargo xtask live-build

# Write to USB (replace VERSION and /dev/sdX with your version and device)
sudo dd if=drivewipe-live-VERSION.iso of=/dev/sdX bs=4M status=progress
```

### PXE Network Boot

DriveWipe Live can be network-booted for wiping entire racks. The PXE artifact (`drivewipe-live-VERSION-pxe.tar.gz`) contains everything needed to seed a TFTP/HTTP server.

```bash
# Extract PXE artifacts from a built image
tar -xzvf drivewipe-live-VERSION-pxe.tar.gz -C /var/lib/tftpboot/

# Configure dnsmasq with the included config
sudo cp /var/lib/tftpboot/dnsmasq.conf /etc/dnsmasq.d/drivewipe.conf
sudo systemctl restart dnsmasq
```

See [`live/pxe/README.md`](live/pxe/README.md) for full PXE setup instructions and QEMU testing.

### Live TUI Features

When running in the live environment, the TUI adds:

- **Live Dashboard** — system overview with kernel module status, CPU/RAM, drive summary
- **HPA/DCO Manager** — detect, remove HPA, restore DCO, freeze DCO with confirmation for destructive actions
- **ATA Security Manager** — view frozen/locked/enabled state, one-click unfreeze via suspend/resume
- **Kernel Module Status** — module version, capabilities bitmask, feature availability

---

## Configuration

Default config location: `~/.config/drivewipe/config.toml`

```toml
default_method = "dod-short"
parallel_drives = 2
auto_verify = true
verify_each_pass = false
remove_hidden_areas = true
auto_report_json = true
log_level = "info"
operator_name = "John Doe"
state_save_interval_secs = 10
notifications_enabled = true
sleep_prevention_enabled = true
auto_health_pre_wipe = true
keyboard_lock_sequence = "unlock"
profiles_dir = "~/.config/drivewipe/profiles"
audit_dir = "~/.local/share/drivewipe/audit"
performance_history_dir = "~/.local/share/drivewipe/performance"

[[custom_methods]]
id = "my-method"
name = "My Custom Method"
description = "Custom 2-pass wipe"
verify_after = true

[[custom_methods.passes]]
pattern_type = "random"

[[custom_methods.passes]]
pattern_type = "zero"
```

---

## Safety

DriveWipe includes multiple safety mechanisms:

1.  **Boot drive detection** — refuses to wipe the drive the OS is running from
2.  **Multi-step confirmation** — shows drive details, requires typing device path, 3-second countdown
3.  **SSD software wipe warning** — recommends firmware erase for SSDs (wear leveling makes software overwrite unreliable)
4.  **USB bridge warning** — firmware commands may fail through USB adapters
5.  **ATA frozen warning** — detects frozen security state, suggests suspend/resume (automatic in live mode)
6.  **HPA/DCO detection** — warns about hidden areas unreachable by software overwrite; live mode can remove them
7.  **Ctrl+C handling** — graceful interruption with state save for resume
8.  **Keyboard lock mode** — prevents accidental keystrokes during operations
9.  **Sleep prevention** — keeps system awake during long operations
10. **Pre-wipe health check** — optional automatic SMART check before wiping

---

## Platform Support

| Feature | Linux | macOS | Windows |
|---|---|---|---|
| Drive enumeration | Full (sysfs) | Full (diskutil) | Full (DeviceIoControl) |
| Raw device I/O | Full (O_DIRECT) | Full (F_NOCACHE) | Full (FILE_FLAG_NO_BUFFERING) |
| Boot drive detection | Full (/proc/mounts) | Full (/sbin/mount) | Full (IOCTL_VOLUME_GET_...) |
| Software wipe methods | Full | Full | Full |
| ATA Secure Erase | Full (SG_IO) | Not supported | Full (IOCTL_ATA_PASS_THROUGH) |
| NVMe Format/Sanitize | Full (nvme ioctl) | Via nvme-cli | Full (IOCTL_STORAGE_...) |
| TCG Opal crypto erase | Full (sed-opal) | Not supported | Not yet |
| SMART health | Full | Full (IOKit) | Full |
| Sleep prevention | Full (D-Bus) | Full (IOPMAssertion) | Full (SetThreadExecutionState) |
| Desktop notifications | Full (D-Bus) | Full (osascript) | Full (toast) |
| **Live environment** | **Full** | N/A | N/A |
| **Kernel module** | **Full** | N/A | N/A |
| **PXE boot** | **Full** | N/A | N/A |

---

## Development

### Automated Versioning

DriveWipe uses a **"Safety First"** automated versioning system. See [DEVELOPMENT.md](DEVELOPMENT.md) for details.

All six crates (`drivewipe-core`, `drivewipe-cli`, `drivewipe-tui`, `drivewipe-gui`, `drivewipe-live`, `xtask`) are versioned independently based on scoped commit messages and LOC thresholds.

### xtask Commands

```bash
cargo xtask bump          # Automated version bumps based on git history
cargo xtask release       # Interactive release wizard
cargo xtask live-build    # Build the live USB image
DRIVEWIPE_LIVE_VERSION=1.1.2 ./scripts/build-live.sh
```

### Testing

```bash
# Run all tests
cargo test --workspace

# Run with verbose output
cargo test --workspace -- --nocapture

# Run live crate tests
cargo test -p drivewipe-live

# Run specific test suite
cargo test -p drivewipe-core --test integration_tests
```

---

## License

DriveWipe is dual-licensed under either of

- [Apache License, Version 2.0](LICENSE-APACHE)
- [MIT License](LICENSE-MIT)

at your option. Free for every use, personal, commercial and government alike.

The optional Linux kernel module in [`kernel/drivewipe`](kernel/drivewipe) is licensed GPL-2.0, as the Linux kernel requires of modules that use its GPL-only interfaces.

Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in DriveWipe, as defined in the Apache-2.0 license, shall be dual-licensed as above, without any additional terms or conditions.

## Contributing

Contributions welcome! See [docs/CONTRIBUTING.md](docs/CONTRIBUTING.md) for guidelines, the [roadmap](docs/ROADMAP.md) for what comes next, and the [hardware test matrix](docs/dev/hardware-test-matrix.md) if you have drives to test on.
