# Changelog

All notable changes to DriveWipe will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [3.0.0] - 2026-12-02

This release fixes firmware erase paths that reported success when nothing was erased, makes every result state the NIST SP 800-88 level it verifiably reached, and signs every report so it can be checked for tampering.

### Corrections to earlier release notes
- **2.0.2 listed `nist-800-88-purge` as a Purge method.** It was a three-pass host overwrite, which NIST SP 800-88 and IEEE 2883 credit only as Clear on every media type. That method has been removed; the `nist-800-88-purge` ID now runs a real device sanitize (see below).
- **2.0.2 said the DriveWipe Secure SSD and NVMe methods "now do what they describe".** The controller sanitize step they ran could not succeed on most drives (ATA skipped SECURITY ERASE PREPARE), and on Linux a rejected NVMe command was counted as a success, so the step could appear to work without erasing anything.
- **1.1.0 listed TCG Opal crypto erase as supported on Linux.** The ioctl numbers and structure layout did not match the kernel's `sed-opal` interface, so the kernel rejected every call and the method could never run.
- **2.0.2 said `cargo audit` was clean.** Four zstd advisories have been published since; they are fixed below.
- **1.3.0 described clone image encryption as complete.** `drivewipe clone --encrypt` never asked for a password, and without one the image was written unencrypted; see Fixed. The same notes said the key came from iterated SHA-256; it is derived with Argon2id.

### Added
- **Signed reports.** Every JSON report is signed with Ed25519 (report format 1.2). `drivewipe verify-report` checks a report and fails on any edit, and `--trusted-key` makes it also fail on a report signed by any key but yours. Each installation creates its own key on first use; `DRIVEWIPE_SIGNING_KEY` points every machine at a shared organisation key, and `drivewipe signing-key` prints the key ID to hand to whoever checks your reports. PDF certificates show the signing key and how to check the signed JSON, and `drivewipe report --format pdf` refuses to print a certificate from a report that fails verification. The signature covers canonical JSON (sorted keys, no whitespace), so other tools can verify reports independently, and a report from a later version with fields this one does not know still verifies; the format is documented in [Signed Reports](docs/user/signed-reports.md). Unsigned reports from earlier versions still load.
- **Firmware methods refuse before writing anything.** A firmware method the drive, controller or platform cannot run is now refused before the marker blocks are written and before any hidden area is removed, so a refused wipe leaves the drive exactly as it was. Each refusal says why: the transport, a frozen or locked drive, a missing controller capability, or the Windows driver rule that blocks it. The NIST Purge method skips candidates that fail this check and explains each one if none can run.
- **`drivewipe psid-revert`** factory-resets a self-encrypting (Opal) drive whose owner password is unknown, using the PSID printed on its label. It refuses the boot drive and drives that are not Opal, and asks for confirmation. Linux and the live image only, as before.
- **Signed build provenance for releases.** Every published file carries a GitHub build-provenance attestation, checkable with `gh attestation verify <file> --repo KodyDennon/DriveWipe`.
- **NVMe firmware erases are tested in CI against an emulated controller.** QEMU's NVMe device runs through the real kernel driver and admin ioctl: Format must erase, keep the namespace's sector size and verify, and the commands QEMU lacks must be refused with the drive untouched.
- **The kernel module is built in CI** with warnings as errors.
- The loop-device test now checks that a real wipe's report verifies, that an edited copy and another key's signature are rejected, and that `psid-revert` refuses a drive that is not self-encrypting without touching it.
- **Verification for every firmware erase.** Before a drive's own sanitize runs, DriveWipe writes unique marker blocks to the first block, the last block and 1,024 blocks between, confirms they landed, and reads them back afterwards. One surviving marker fails the wipe. Firmware erases were previously reported as successful with verification "not performed", which NIST SP 800-88 and IEEE 2883 do not allow for Purge.
- **Sanitization level on every result.** Reports and certificates now record the level reached (Purge, Clear or None), the media type, how the wipe was verified, the DriveWipe version, and notes explaining each decision. A wipe that was not verified, or that left a hidden area in place, is recorded as reaching no level. The report format version is now 1.1; older reports still load.
- **`nist-800-88-purge` is now a device sanitize.** It picks the strongest Purge-capable command the drive supports (NVMe Sanitize, NVMe cryptographic Format, TCG Opal revert, or ATA Secure Erase on a hard disk) and refuses, with an explanation, a drive that can only reach Clear.
- **macOS runs the same NVMe engine as Linux and Windows.** Admin commands go through `nvme admin-passthru`, so macOS gets the same capability checks, status decoding and sanitize monitoring instead of a bare `nvme format` call.
- The installer test now proves that a release with no `SHA256SUMS.txt` is refused.
- **`drivewipe methods`** lists every registered method with its pass count, type and whether its standard mandates verification, in table, JSON or plain-id form. There was previously no way to discover the available method IDs from the tool itself. It needs no privileges.

### Fixed
- **Linux: a rejected NVMe Format or Sanitize was reported as a success.** The kernel returns the NVMe status as a positive value and only negative values were treated as errors. All three platforms now decode the status and explain common rejections (unsupported action, sanitize in progress, write protected).
- **NVMe Sanitize completion was misread.** A failed status read, a sanitize that never started, and the "completed without deallocation" state were all handled wrongly, and on Windows the wait ended after the first successful status read, about one second into a sanitize that takes minutes or hours. Progress now comes from the Sanitize Status log on every platform, and a sanitize that never starts or ends in failure is an error.
- **NVMe Format always used LBA format 0,** which could reformat a 4K-sector drive to 512-byte sectors. It now keeps the namespace's current format, and checks the controller supports the requested erase before issuing it.
- **ATA Secure Erase could fail and leave the drive locked.** SECURITY ERASE PREPARE was never sent, so ACS-compliant drives aborted the erase, and the temporary password was left set, locking the drive at its next power cycle. The command sequence now follows ACS-3, the password is always removed on failure, the error names the exact `hdparm` command to recover a drive, and an erase that leaves the password set is not trusted. The erase timeout now scales with capacity and the drive's own estimate (two-minute units, previously read as minutes) instead of a fixed 12 hours that a large hard disk can exceed.
- **TCG Opal crypto erase never ran** because of wrong ioctl numbers and structure layouts; both are now checked against the kernel headers at compile time, and drive discovery reports which drives really are Opal self-encrypting drives.
- **A wipe could silently resume another drive's saved session** when two drives shared a blank or generic serial, as many USB adapters report, leaving part of the new drive unwritten. Sessions now resume only on a drive whose serial, model and capacity all match, never on an empty serial, and only after confirmation. The queue records each drive's identity when it is added and refuses to wipe a different drive at that path.
- **A resumed random pass always failed verification,** because its seed was not saved. The seed is now part of the session state; an older session with no seed restarts that pass instead of resuming it.
- **Windows offered firmware erases its own drivers block.** Since Windows 8, Microsoft's storage drivers pass ATA Security erase commands only under WinPE, and only with the user password `AutoATAWindowsString12345678901`; NVMe Format only under WinPE; and NVMe Sanitize only under WinPE before Windows 11 and Windows Server 2022. DriveWipe now detects WinPE and the Windows build, offers only what the driver will pass, and explains how to proceed (boot the live image or WinPE) when a blocked method is requested. The ATA temporary password is now Microsoft's string on every platform, so a single recovery command works whichever system started the erase.
- **ATA security state was never read** on Linux or Windows, so ATA Secure Erase was offered or refused without knowing whether the drive supported it or was frozen.
- **The GUI ignored the wipe result,** so hidden-area warnings and the outcome were not shown, and its auto-report setting never saved a report.
- **The installer installed unverified binaries** when no SHA-256 tool was present or the release had no checksum file. Both now stop the install unless `--no-verify` is passed.
- **The Linux kernel module's NVMe passthrough handed the NVMe driver a kernel address** where it expects a user one. It now reports the operation as unsupported (DriveWipe uses the kernel's own NVMe interface, which works), and the module builds against current kernels.
- **`drivewipe clone --encrypt` wrote unencrypted images.** The command never asked for a password, and the image writer silently dropped encryption when none was given. It now asks for the password at the terminal (twice when creating an image), and asking for encryption without a password is an error that creates no file. Encrypted images could also not be restored from the command line; `--encrypt` now asks for the password there too.
- **Cloning did not refuse the boot drive** as its documentation said. The command line now refuses to write to the drive the system booted from, and to a target that is the same as the source.
- A crafted clone image whose nonce was not 16 bytes crashed the restore; it is now an error.
- **Terminal UI menu keys `7` to `0` did nothing.** The menu showed number keys for the live-image entries and Quit that were never wired up. The menu, its keys and the help screen now come from one list.
- The README's examples for `health`, `profile`, `forensic`, `clone` and `partition` used arguments those commands do not accept, and the cloning guide described flags that never existed.
- Updated `zstd` to 0.13.6, clearing RUSTSEC-2026-0391, -0398, -0403 and -0410, and updated `tokio`, `rustix`, `async-executor`, `clipboard-win` and `pin-project-lite` past their unsound or yanked releases.

### Changed
- **Cloning and partition editing are now an optional build feature, `drive-tools`, off by default.** DriveWipe ships as an erasure tool, and these write to drives for other purposes. Release builds no longer contain the `clone` and `partition` commands or their screens, nor the zstd, flate2, BLAKE3 and Argon2 code they need. Build with `--features drive-tools` to include them; CI builds and tests that configuration on every platform.
- **Licence: DriveWipe is now dual-licensed under MIT or Apache-2.0,** at your option, replacing the custom licence. The optional Linux kernel module remains GPL-2.0, as the kernel requires.
- The NVMe experience option is labelled "Controller sanitize + verified overwrite (report states Purge or Clear)" instead of "NIST SP 800-88 Purge", because its level depends on whether the drive's sanitize succeeds.
- Hidden-area sweeps also run before ATA firmware erases, since ATA Secure Erase does not reach an HPA.
- All 27 methods are now exercised against a real block device in CI, not just the five that were checked by hand: the 18 software methods each wipe and verify a loop device, and the 9 firmware methods must refuse unsupported media cleanly rather than panicking or reporting a false success. `scripts/test-device.sh --all` enumerates them from the binary, so a newly added method is covered without editing the script.
- `drivewipe methods` and `drivewipe report` no longer print a privilege warning; neither touches a device.

## [2.0.4] - 2026-07-31

### Fixed
- **Wiping a real block device failed with `EINVAL`; the engine had never worked outside the test mock.** A page-aligned write buffer was allocated and then copied into a plain `Vec<u8>` before being handed to the write, and both verifiers read into unaligned `Vec<u8>` the same way. `Vec<u8>` carries no alignment guarantee, and `O_DIRECT` rejects any I/O whose user buffer is not aligned to the device's logical block size, so the alignment was discarded one line before it mattered. The aligned buffers now move into the blocking task and back rather than being copied, which also removes a 4 MiB memcpy per iteration. Every release before this one — v1.x included — could not wipe a physical drive.
- The unit suite could not catch this: its mock implements `RawDeviceIo` over a `Vec` and never touches `O_DIRECT`. `scripts/test-device.sh` now wipes and verifies a real loop device, and runs in CI.

## [2.0.3] - 2026-07-31

### Fixed
- **`curl | sh` installs failed at extraction.** `tar` applies `-C` before resolving the archive path, so the absolute path passed to `-f` was looked up relative to the new directory. Installing from an already-extracted archive was unaffected, which is why it was not caught earlier — that path never extracts anything. The download path is now covered by `scripts/test-install.sh`, which stands a local HTTP server in for GitHub Releases and checks install, checksum verification, tamper rejection, `--version` pinning and uninstall; it runs in CI on Linux and macOS.

## [2.0.2] - 2026-07-31

Major release focused on making the DoD and mil-spec wipe methods genuinely
complete and verifiable on Linux.

> `v2.0.0` and `v2.0.1` were tagged but never published — the release gate
> caught a flaky test and then a missing `rustfmt` component before any artifact
> was built, and release tags are immutable. `2.0.2` is the first published
> release of this work.

### Added
- **One binary instead of three** — `drivewipe` now contains the CLI, terminal UI and desktop UI, and chooses between them from how it is invoked: a bare call on a terminal opens the TUI, `--gui` opens the desktop window, and any subcommand runs the CLI. Piped or redirected invocations fall back to the CLI so scripts and cron jobs stay predictable. `drivewipe-tui` and `drivewipe-gui` continue to work as symlinks, dispatched on argv[0]. Server and live-image builds can drop the desktop interface with `--no-default-features --features pdf-report`.
- **One-command installer** — `install.sh` detects platform and architecture, downloads the matching release, verifies it against the published SHA-256 checksum before installing, sets up `/usr/local/bin` (or `~/.local/bin` without root), writes a desktop entry, and supports `--uninstall`, `--version` and `--prefix`. It is also shipped inside each release archive for offline installs.
- **Six new sanitization standards** — NIST SP 800-88 Clear (`nist-800-88-clear`) and Purge (`nist-800-88-purge`), AFSSI-5020 (`afssi-5020`), AR 380-19 (`ar-380-19`), NAVSO P-5239-26 (`navso-p-5239-26`), and VSITR (`vsitr`). The CLI and README previously claimed NIST SP 800-88 compliance while no such method existed; selecting it returned "Unknown wipe method".
- **Byte-for-byte verification of random passes** — random passes are now reproduced from their AES-256-CTR seed and compared against the full device surface. Previously a random pass could only be sampled: 16 blocks were read and checked for being non-zero, so a sector that silently failed to take the write passed unnoticed. Both DoD methods end on a random pass and were therefore the least-verified methods in the tool.
- **Per-pass verification** — `--verify-each-pass` (config: `verify_each_pass`) reads the whole surface back after every pass instead of only the last, producing per-pass evidence at roughly double the wall-clock time.
- **Pre-wipe HPA/DCO removal** — hidden areas are now cleared before the overwrite begins, and the recovered capacity is wiped. Previously HPA/DCO were only *detected*, and only in the TUI; a wipe of a drive with a Host Protected Area left the hidden sectors intact and still reported success. Controlled by `remove_hidden_areas` (default on); an area that cannot be removed is reported as a warning on the certificate.
- **TRIM/discard support** — `BLKDISCARD` is issued across the whole device after the overwrite passes for the SSD, NVMe and USB secure methods.
- **Offset-addressable patterns** — `PatternGenerator::fill_at` keys every pattern to its absolute device offset, making all passes reproducible and keeping a resumed pass byte-identical to an uninterrupted one.

### Changed
- **BREAKING: `PatternGenerator` trait** — implementors must now provide `fill_at(&mut self, offset: u64, buf: &mut [u8])`. `fill(buf)` remains as a provided method delegating to `fill_at(0, buf)`.
- **BREAKING: `WipeMethod` trait** — gained `before_passes` and `after_passes` hooks (both defaulted) for hybrid methods that combine controller sanitize, overwrite, and TRIM.
- **BREAKING: HPA/DCO relocated** — `hpa`, `dco`, `kernel_module` and `dma_io` moved from `drivewipe-live` to `drivewipe-core` under `drivewipe_core::hidden`, so the wipe engine itself can clear hidden areas. `drivewipe-live` re-exports them, so existing `drivewipe_live::hpa::*` paths still resolve.
- **`includes_verification()` is now honoured** — it was previously dead code referenced only by tests, so disabling `auto_verify` silently skipped verification even for methods whose specification mandates it. Methods that require verification now always run it; `auto_verify` can add verification but no longer removes it.
- **Gutmann pattern table corrected** — passes 10-25 are now the full sixteen constants `0x00`-`0xFF` (only seven were present, and `0x77` was missing entirely), and passes 29-31 (`0x6D B6 DB`, `0xB6 DB 6D`, `0xDB 6D B6`) have been added; they were absent.
- **Repeating patterns are now continuous** — multi-byte sequences are phased to the device offset instead of restarting at every 4 MiB buffer boundary.
- **DriveWipe Secure methods now do what they describe** — the SATA SSD and NVMe methods documented TRIM and firmware sanitize steps they never performed, and those strings appear on signed certificates. Controller sanitize now runs before the overwrite passes (so the passes leave the final verifiable pattern), with TRIM after.
- **TUI live screens enabled by default** — the `live` feature is now a default feature, so HPA/DCO Manager, ATA Security, Kernel Module Status and the Live Dashboard are present in a stock build instead of being compiled out.
- **TUI settings are table-driven** — settings rendering and key handling now share one definition rather than duplicating hardcoded indices in three places, and the screen exposes Auto Verify, Verify Every Pass, Remove Hidden Areas and Default Method.

### Fixed
- Under per-pass verification the session verdict was taken from the last pass alone, so a failure on an earlier pass was discarded and the wipe still reported success.
- The GUI opened the device without sweeping HPA/DCO, so a wipe started from the desktop interface left hidden sectors intact even though the CLI and TUI covered them.
- `SHA256SUMS.txt` in each release covered only one of the eight published artifacts, because the generating glob (`drivewipe-*`) did not match the desktop archives (`DriveWipe-*`) — while the release notes told users to verify their downloads against it.
- Release notes advertised a Live ISO that was silently omitted whenever the ISO build produced nothing; the ISO row now appears only when the file actually ships.
- Removed `quick-xml`, an unused dependency, and updated the lockfile, clearing all outstanding `cargo audit` vulnerabilities.
- Replaced the abandoned `genpdf` with `printpdf`, which drops `lopdf 0.26` and RUSTSEC-2026-0187 entirely — `cargo audit` is now clean with no suppressions — along with the unmaintained `rusttype`, `ttf-parser` and `stb_truetype` font crates.
- PDF certificates previously required a LiberationSans font file in one of four Linux paths and failed outright when none was found, so `--report-pdf` could not work on macOS or Windows. The certificate now uses the PDF base-14 fonts and needs no font files at all.
- PDF certificate metadata recorded the Unix epoch as its creation date; it now carries the wipe's completion time, the device, and the operator.
- Certificates now list per-pass verification results, warnings and errors, so an unremovable hidden area or a failed pass appears on the document itself.
- Verification no longer selects its strategy by substring-matching the pattern's display name.
- Resumed random passes are now consistent with the bytes already written.
- Remaining `collapsible_match` clippy lints in the TUI.

## [1.3.0] - 2026-03-13

### Added
- **Clone Image Encryption** — AES-256-CTR stream encryption for `.dwc` image files with SHA-256 iterated key derivation, per-chunk incrementing nonces, and password-based encrypt/decrypt workflow.
- **Partition-Aware Cloning** — Intelligent clone mode that parses GPT/MBR tables, copies partition table headers and each partition individually, skips unallocated space, and warns when partitions exceed target capacity.
- **Bandwidth Throttling** — Configurable rate limiting (`bandwidth_limit_bps`) for block, image, and partition-aware clone operations to prevent I/O saturation.
- **Forensic Hidden Area Detection** — Partition gap analysis that detects unallocated regions between partitions, scans for data remnants in gaps, identifies hidden/diagnostic MBR partitions, and reports HPA/DCO status.
- **GUI Forensic Execution** — Fully wired forensic scanning in the iced GUI with entropy stats, signature hits, sampling results, and hidden area findings displayed in real time.
- **GUI Clone Execution** — End-to-end clone workflow in the GUI with drive selection, start button, live progress bar, throughput display, and completion status.
- **TUI Partition CRUD** — Interactive partition management in the TUI: `d` to delete partitions, `n` to create partitions in the largest unallocated gap with 1 MiB alignment.
- **Enriched DFXML Export** — Forensic exports now include hidden area analysis, entropy statistics, and statistical sampling data alongside signature hits.

### Changed
- **Dependencies** — Updated console 0.16, iced 0.14, toml 1.0, quick-xml 0.38, nix 0.31, rand 0.10, toml_edit 0.23, upload-artifact v7, download-artifact v8.
- **Forensic Reports** — Conclusions now include hidden partition findings, unallocated gap data remnants, and HPA/DCO detection status.
- **Cross-Platform Tooling** — Added `scripts/cross-check.sh` for local Linux/Windows cross-compilation validation using `cargo-zigbuild`.

### Fixed
- **Clippy Compliance** — Resolved all clippy lints including `io_other_error`, `manual_div_ceil`, `missing_transmute_annotations`, and `redundant_closure_call`.
- **iced 0.14 Migration** — Fixed checkbox API, Pixels type (u16→f32), application builder, and stream channel typing for iced 0.14 compatibility.
- **rand 0.10 Migration** — Updated trait imports from `Rng::random` to `RngExt::random` and `RngExt::random_range`.

## [1.2.0] - 2026-03-11

### Added
- **Partition Persistence** — Native GPT/MBR partition table writing with automatic CRC32 recalculation and protective MBR generation.
- **Image-Based Cloning** — New cloning engine supporting backup to and restore from `.dwc` compressed image files using Zstd or Gzip.
- **GUI Engine Integration** — Fully wired the `iced` graphical interface to the core library, enabling real-time wipe progress, async health checks, and partition visualization.
- **Partition CLI/TUI** — Added `create`, `delete`, and `resize` subcommands to the CLI and interactive triggers to the TUI Partition Manager.
- **Memory Safety Core** — Introduced `DeviceWrapper` to safely handle fat-pointer trait objects across async/thread boundaries, resolving critical `E0606` casting errors.

### Changed
- **Async Test Suite** — Migrated the entire test suite (112+ tests) to `tokio::test` for full async compatibility.
- **Dependency Refactor** — Resolved cyclic dependencies between `core` and `live` crates by decoupling forensic orchestration.

### Fixed
- **Build Quality** — Resolved all compiler warnings and lint issues across the entire workspace.
- **CLI/TUI Stability** — Fixed borrow-after-move errors in partition management commands.

## [1.1.13] - 2026-03-03

### Fixed
- **Code Style** — Applied `cargo fmt` to resolve CI formatting failures.
- **Maintenance** — Re-synchronized workspace versions after v1.1.12 CI failure.

## [1.1.12] - 2026-03-03

### Fixed
- **Maintenance Update** — Synchronized workspace versions and updated changelog for consistency across all crates.

## [1.1.11] - 2026-03-02

### Fixed
- **Live Environment** — Removed missing `sdparm` package in Alpine 3.21 to resolve build failures.

## [1.1.10] - 2026-03-02

### Fixed
- **Build Tooling** — Ensured build directory exists in `build-live.sh` before writing artifacts.

## [1.1.9] - 2026-03-02

### Fixed
- **CI Stability** — Applied exhaustive ioctl type casts to resolve platform-specific compilation errors on Linux runners.

## [1.1.8] - 2026-03-02

### Fixed
- **Cross-Compilation** — Fixed `linux-musl` target builds by resolving dependency conflicts in `drivewipe-core`.

## [1.1.7] - 2026-03-02

### Fixed
- **Style Consistency** — Applied `cargo fmt` canonical import ordering across the entire workspace.

## [1.1.6] - 2026-03-02

### Fixed
- **Windows Safety** — Removed unused `mut` from `privilege.rs` `TOKEN_PRIVILEGES` variables to satisfy strict clippy lints.

## [1.1.5] - 2026-03-02

### Fixed
- **Production Windows I/O** — Removed debug logging from production builds and resolved all remaining clippy errors for Windows targets.

## [1.1.4] - 2026-03-02

### Fixed
- **Feature Gating** — Correctly gated `LIVE_MENU_ITEMS` and fixed release CI `--all-features` issues.

## [1.1.3] - 2026-03-02

### Fixed
- **Comprehensive Cross-Platform Guards** — Applied `#[cfg(all(feature = "live", target_os = "linux"))]` to all live feature usages in `app.rs`, `ui/mod.rs`, and `ui/main_menu.rs`, permanently preventing compile failures on macOS and Windows.
- **CI Fix** — Removed `--all-features` from `ci.yml` checks and clippy so the `live` feature is never activated on non-Linux CI runners.

## [1.1.2] - 2026-03-02

### Fixed
- **Universal Compilation** — Decoupled the `live` feature from standard macOS/Windows builds, fixing the `drivewipe-live` dependency resolution error.
- **CI Modernization** — Optimized GitHub Actions to use platform-aware feature flagging instead of a blanket `--all-features` check.

## [1.1.1] - 2026-03-02

### Fixed
- **Windows/macOS Compilation** — Gated Unix-specific `drivewipe-live` modules to fix workspace compilation on non-Linux platforms.
- **CI Dependencies** — Added missing system libraries to GitHub Actions for GUI builds.
- **Artifact Synchronization** — Fixed path mismatches in release automation for ISO and PXE assets.

## [1.1.0] - 2026-03-02

DriveWipe 1.1.0 is a major release that transforms the project from a wipe-only tool into a comprehensive drive management, forensics, and sanitization platform. This release adds 10 new core modules, expands the CLI with 5 new subcommands, adds 7 new TUI screens, delivers a full graphical interface, and includes build tooling for bootable live USB images.

### Added

- **Audit Log System** — Structured JSONL event logging for all operations with timestamps, operator identification, and device tracking. Covers wipe, clone, partition, forensic, health, and configuration events with configurable severity levels.
- **Drive Health Monitoring** — Full SMART attribute parsing for ATA drives and NVMe health log parsing. Includes drive health snapshots with save/load support, pre/post-wipe health comparison with automated pass/fail verdicts, and sequential read/write micro-benchmarks.
- **Drive Profile Database** — Manufacturer-specific profiles for Samsung EVO/Pro, WD Blue, Seagate Barracuda, Crucial MX, Intel SSD, Kingston, plus generic profiles for HDD, SSD, and NVMe. Profiles include model regex matching, SLC cache size hints, over-provisioning ratios, recommended wipe methods, and performance characteristics loaded from TOML files.
- **Drive Cloning** — Block-level sector-by-sector cloning with hash verification, partition-aware cloning with automatic resize-to-fit, optional compression (flate2/zstd), and AES-256 encryption. Image format uses chunked data with metadata headers for resume support.
- **Partition Manager** — GPT and MBR partition table parsing with full CRC32 validation. Supports create, delete, resize, and move operations with overlap detection, bounds checking, and data preservation. Includes filesystem detection via magic bytes for ext4, NTFS, FAT32, exFAT, XFS, and Btrfs.
- **Forensic Toolkit** — Per-sector entropy calculation with heatmap data generation, file signature scanning for common formats (JPEG, PDF, DOCX, EXE, ZIP, PNG, MP3, SQLite, etc.), statistical random sector sampling with configurable confidence levels, and HPA/DCO hidden area detection. Generates formal forensic reports with hash chains and chain-of-custody metadata, plus DFXML export.
- **Time Estimation Engine** — EMA-smoothed throughput tracking, multi-pass awareness with separate write/verify estimates, drive profile integration for SLC cache cliff prediction, confidence intervals (best/expected/worst), per-pass ETA breakdown, calibration period, and historical performance database with per-device load/save.
- **Sleep Prevention** — RAII `SleepGuard` that prevents system sleep during long-running operations. Supports Linux (D-Bus logind Inhibit), macOS (IOPMAssertionCreateWithName), and Windows (SetThreadExecutionState).
- **Desktop Notifications** — Cross-platform notification support via notify-rust for Linux (D-Bus freedesktop notifications), macOS (osascript), and Windows (toast notifications). Fires on operation completion with configurable urgency levels.
- **Keyboard Lock Mode** — Prevents accidental interruption during critical operations. Uses a configurable unlock key sequence with ring buffer matching. Emits lock/unlock events to the audit log.
- **DriveWipe Secure Wipe Method** — 4 specialized variants optimized per storage type:
  - **HDD**: Multi-pass pattern writes with verification
  - **SATA SSD**: Overwrite + TRIM + overwrite + ATA Secure Erase (if supported) + verify
  - **NVMe**: Overwrite + deallocate + NVMe Format/Sanitize (if supported) + overwrite + verify
  - **USB**: Multi-pass overwrite + verify (limited by USB controller throughput)
- **CLI Subcommands**:
  - `drivewipe health <device>` — Display SMART data, save/load health snapshots, compare before/after
  - `drivewipe profile <device>` — Show matched drive profile with recommendations
  - `drivewipe clone <source> <target>` — Block or partition-aware cloning with `--compress`, `--encrypt`, `--mode` flags
  - `drivewipe partition list|create|delete|resize|move` — Full partition management
  - `drivewipe forensic scan|report|compare` — Forensic analysis with JSON report output
- **TUI Screens**:
  - Main Menu — Central navigation hub for all features
  - Drive Health — SMART attribute table with color-coded health indicators
  - Clone Setup & Progress — Source/target selection, mode picker, real-time throughput display with background clone operations
  - Partition Manager — Live partition table reading and display
  - Forensic Analysis — Background scanning with entropy and signature results
  - Settings — Toggle auto-reports, notifications, sleep prevention, and auto health checks
- **GUI Application** (iced 0.13) — Full graphical interface with 9 screens (drive select, method select, confirmation, wipe progress, health, clone, partition, forensic, settings), themed with consistent color system, version display, and responsive layouts.
- **Build System**:
  - `scripts/build.sh` — Cross-platform build script with `--dev`, `--portable`, `--no-gui`, and `--install` flags
  - `scripts/build-live.sh` — Docker-based Alpine Linux bootable USB image builder with UEFI (GRUB) and BIOS (SYSLINUX) boot support
  - `release.sh` (gitignored, local-only) — Automated release script that detects platform, builds release binaries, bumps version, creates git tag, and uploads to GitHub Releases. Supports `--attach <tag>` to add platform-specific builds to an existing release without creating a new one.
- **Bootable Live USB** — Alpine Linux-based minimal live image with auto-launch TUI, pre-installed storage drivers (SATA, NVMe, USB, SCSI), udev device enumeration, and target image size under 256MB.
- **Documentation** — User guides for installation, quickstart, wipe methods, cloning, health monitoring, forensics, configuration reference, and troubleshooting. Developer docs for architecture and testing.
- **Tests** — 267 tests across workspace including partition CRUD operations, GPT CRC32 validation, profile matching, audit logging, health snapshots, keyboard lock, time estimation, and MockDevice test infrastructure.

### Changed

- Wipe method registry expanded from 17 to 21 methods (9 software + 8 firmware + 4 DriveWipe Secure).
- Progress event system expanded with 12 new variants for health, clone, partition, and forensic operations.
- `DriveWipeConfig` expanded with configuration for profiles directory, notification preferences, sleep prevention, keyboard lock sequence, auto health checks, audit directory, and performance history.
- Error types expanded with 16 new variants covering all new modules.

### Fixed

- GPT partition table CRC32 validation now fully implemented (was previously a TODO stub).
- All compiler warnings resolved across the entire workspace (0 warnings).

### Known Limitations

- ATA Secure Erase is not supported on macOS (no reliable ATA passthrough).
- NVMe commands on macOS require `nvme-cli` (`brew install nvme-cli`).
- TCG Opal crypto erase is only supported on Linux.
- GUI uses default iced theme styling; custom dark theme is planned.
- Live USB image builder requires Docker and root privileges.

---

## [0.1.5] - 2026-02-28

### Added

- Comprehensive implementation plan and archived completed development phases.

### Fixed

- Stabilized throughput display with EMA smoothing and longer measurement windows to prevent erratic readings.

### Changed

- Major performance optimizations across I/O, pattern generation, and TUI rendering.
- Professional security-focused TUI redesign with modern layout.

---

## [0.1.4] - 2026-02-27

### Added

- Complete TUI overhaul with modern design, sparkline throughput chart, scrollable log viewer, and keyboard-driven navigation.
- Debug logging infrastructure with `eprintln` converted to `log::debug` to prevent TUI interference.

### Fixed

- Windows: Set disk OFFLINE and use synchronous I/O to resolve write failures.
- Windows: Add `SeManageVolumePrivilege`, `SeBackupPrivilege`, `SeRestorePrivilege` for raw disk I/O.
- Windows: Remove unnecessary volume dismount/lock, use zero sharing mode for exclusive physical drive access.
- Windows: Add `WRITE_DAC`, `READ_CONTROL`, `SYNCHRONIZE` access rights.
- Windows: Enable `FSCTL_LOCK_VOLUME` and `FSCTL_ALLOW_EXTENDED_DASD_IO` for Windows 11 compatibility.
- Windows: Add delay after dismount and use exclusive write access.
- Windows: Filter key events to `Press`-only to prevent double input from `Press`+`Release`.

---

## [0.1.3] - 2026-02-26

### Added

- Administrator reminder in Windows TUI confirmation dialog.
- Comprehensive Windows debugging with file-based debug log at `%TEMP%\drivewipe_debug.log`.
- Device unmounting before raw I/O on all platforms.
- Improved boot drive detection and config fallbacks.

### Fixed

- Windows TUI: "device disconnected" error on wipe start (Windows device paths don't support `.exists()` check).
- Windows: DoD wipe verification buffer alignment issues with `FILE_FLAG_NO_BUFFERING`.
- Windows TUI: Drive capacity now displays correctly (fixed `IOCTL_DISK_GET_LENGTH_INFO` access mode).
- Verification warnings and errors now properly sent as `ProgressEvent` messages.

---

## [0.1.2] - 2026-02-25

### Added

- All firmware wipe implementations fully cross-platform:
  - ATA Secure Erase: Linux (`SG_IO` + `ATA_16` CDB), Windows (`IOCTL_ATA_PASS_THROUGH`)
  - NVMe Format/Sanitize: Linux (`NVME_IOCTL_ADMIN_CMD`), macOS (`nvme-cli` shell-out), Windows (`IOCTL_STORAGE_PROTOCOL_COMMAND`)
  - TCG Opal crypto erase: Linux (`sed-opal` kernel ioctls)
- Windows platform support for drive enumeration, raw device I/O, and all wipe methods.
- GitHub Actions release workflow for 6 platform targets (Linux/macOS/Windows x86_64/ARM64).
- `WipeSession` firmware dispatch — `execute_firmware()` on `WipeMethod` trait skips software write loop for firmware methods.

### Fixed

- Windows-only clippy lints and cross-platform compilation errors.
- Unix-only `extract_base_device` gated behind `#[cfg(unix)]`.
- Test path separators for Windows CI.

---

## [0.1.1] - 2026-02-24

### Added

- Safety First automated versioning system (`xtask bump`).
- Comprehensive audit fixes and expanded test suite.

### Fixed

- Documentation link issues and doc comment formatting.

---

## [0.1.0] - 2026-02-23

Initial release of DriveWipe.

### Added

- **Core library** (`drivewipe-core`):
  - 9 software wipe methods: Zero Fill, One Fill, Random (AES-256-CTR), DoD 5220.22-M (3-pass), DoD 5220.22-M ECE (7-pass), Gutmann (35-pass), HMG IS5 Baseline, HMG IS5 Enhanced, RCMP TSSIT OPS-II
  - 8 firmware wipe methods: ATA Secure Erase, ATA Enhanced Secure Erase, NVMe Format (User Data Erase & Cryptographic Erase), NVMe Sanitize (Block Erase, Crypto Erase, Overwrite), TCG Opal Crypto Erase
  - Custom user-defined wipe methods via `config.toml`
  - AES-256-CTR cryptographic PRNG with hardware AES-NI acceleration
  - Method registry with software + firmware method lookup
  - Linux raw device I/O (`O_DIRECT | O_SYNC | O_NOFOLLOW`, `BLKSSZGET` ioctl)
  - macOS raw device I/O (`F_NOCACHE`, `DKIOCGETBLOCKSIZE` ioctl, `/dev/rdisk` paths)
  - Page-aligned buffer allocation for direct I/O
  - Linux drive enumeration via sysfs (`/sys/block/`)
  - macOS drive enumeration via `diskutil` plist parsing
  - Boot drive detection (Linux: `/proc/mounts`, macOS: `/sbin/mount`)
  - Pattern-based and zero-optimized read-back verification
  - Session resume from saved state (JSON persistence with device serial matching)
  - JSON report generation (automatic after every wipe)
  - PDF report generation ("Data Sanitization Certificate" via `genpdf`)
  - Progress event system via crossbeam channels
  - Cooperative cancellation via `CancellationToken`
  - Multi-step safety confirmation system
- **CLI** (`drivewipe`): Subcommands for list, wipe, verify, info, report, queue, resume. Force mode for scripted use. Interactive confirmation with countdown.
- **TUI** (`drivewipe-tui`): Drive selection table, method picker with per-drive suggestions, multi-drive wipe dashboard with progress gauges, scrollable log viewer.
- **Test suite**: 130 tests covering types, config, errors, patterns, PRNG, aligned buffers, wipe sessions, verification, cancellation, method registry, and report serialization.
- GitHub Actions CI (build, test, clippy, fmt, docs, security audit) across Linux, macOS, and Windows.

[Unreleased]: https://github.com/KodyDennon/DriveWipe/compare/v3.0.0...HEAD
[3.0.0]: https://github.com/KodyDennon/DriveWipe/compare/v2.0.4...v3.0.0
[2.0.4]: https://github.com/KodyDennon/DriveWipe/compare/v2.0.3...v2.0.4
[2.0.3]: https://github.com/KodyDennon/DriveWipe/compare/v2.0.2...v2.0.3
[2.0.2]: https://github.com/KodyDennon/DriveWipe/compare/v1.3.0...v2.0.2
[1.3.0]: https://github.com/KodyDennon/DriveWipe/compare/v1.2.0...v1.3.0
[1.2.0]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.13...v1.2.0
[1.1.13]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.12...v1.1.13
[1.1.12]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.11...v1.1.12
[1.1.11]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.10...v1.1.11
[1.1.10]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.9...v1.1.10
[1.1.9]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.8...v1.1.9
[1.1.8]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.7...v1.1.8
[1.1.7]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.6...v1.1.7
[1.1.6]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.5...v1.1.6
[1.1.5]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.4...v1.1.5
[1.1.4]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.3...v1.1.4
[1.1.3]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.2...v1.1.3
[1.1.2]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.1...v1.1.2
[1.1.1]: https://github.com/KodyDennon/DriveWipe/compare/v1.1.0...v1.1.1
[1.1.0]: https://github.com/KodyDennon/DriveWipe/compare/v0.1.5...v1.1.0
[0.1.5]: https://github.com/KodyDennon/DriveWipe/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/KodyDennon/DriveWipe/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/KodyDennon/DriveWipe/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/KodyDennon/DriveWipe/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/KodyDennon/DriveWipe/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/KodyDennon/DriveWipe/releases/tag/v0.1.0
