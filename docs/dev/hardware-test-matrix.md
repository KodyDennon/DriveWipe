# Hardware test matrix

DriveWipe's firmware erase paths talk to drive controllers, and no simulator
reproduces every controller quirk. This page lists what is already proven in
software, what can still be emulated, and the physical hardware and test runs
needed before a firmware path can be called verified on real drives.

A path is **verified** only when every row for it below has passed on real
hardware, with the result recorded in the log at the end of this page.

## What is already proven without hardware

| Area | How | Where |
|---|---|---|
| ATA Security Erase command sequence (IDENTIFY, SET PASSWORD, ERASE PREPARE, ERASE UNIT, IDENTIFY), password cleanup on every failure, frozen/locked/expired refusal, timeout sizing | `FakeDrive`, a scripted model of the ACS-3 security state machine | `crates/drivewipe-core/src/wipe/firmware/ata.rs` tests |
| SAT sense decoding (descriptor and fixed format) | Unit tests on captured byte layouts | `ata.rs` tests |
| NVMe Format and Sanitize: capability checks, status decoding, LBA format preservation, Sanitize Status log handling (never started, failed, completed without deallocation, read failures) | `FakeController`, a scripted NVMe admin queue | `crates/drivewipe-core/src/wipe/firmware/nvme.rs` tests |
| nvme-cli status parsing (macOS transport) | Unit tests on nvme-cli's stderr format | `nvme.rs` tests |
| TCG Opal sequence (take ownership, activate LSP, revert TPer), resume after interruption, foreign-owner refusal; ioctl numbers and struct sizes | Fake `OpalOps`; compile-time asserts against the kernel's `sed-opal.h` layout | `crates/drivewipe-core/src/wipe/crypto_erase.rs` |
| Windows firmware policy (WinPE, Windows 10 vs 11 / Server 2022) and the registry detection itself | Unit tests; detection runs on every Windows CI runner | `crates/drivewipe-core/src/wipe/firmware/windows_env.rs` |
| Marker verification: erased, crypto-erased, partial, untouched, unreadable, markers that never landed | In-memory device | `crates/drivewipe-core/src/verify/markers.rs` |
| Whole firmware session: drive that erases, erases half, lies about erasing, or rejects; hybrid methods; resume with and without a saved seed; cancellation | Fake controller over a 16 MiB shared device | `crates/drivewipe-core/tests/firmware_session_tests.rs` |
| Every software method against the real Linux block layer (`O_DIRECT`, alignment) | Loop device in CI | `scripts/test-device.sh --all` |
| Installer download, checksum, tamper and missing-checksum refusal | Local HTTP server in CI | `scripts/test-install.sh` |
| macOS build under `-D warnings` | Cross-clippy for `aarch64-apple-darwin` (build scripts stubbed; type-checking only) and the macOS CI runner | CI |

## Emulation still worth adding

These can run on the Linux devbox or in CI without buying anything. Each must
be checked against the emulator's current source before relying on it.

| Emulator | Could cover | Notes |
|---|---|---|
| QEMU `-device nvme` in a Linux VM | Identify, Get Log Page, Format NVM through the real `NVME_IOCTL_ADMIN_CMD` path; marker verification after a real Format | Check `hw/nvme/ctrl.c` for which Format SES values and whether Sanitize are implemented before writing tests that expect them. |
| QEMU NVMe with several LBA formats | That Format keeps the namespace's current format (512 vs 4096) | Same caveat. |
| Linux `scsi_debug` module | UNMAP/TRIM after the overwrite passes, odd block sizes, read errors injected after an erase | No ATA security or NVMe. |
| Linux `nvmet` loopback target | NVMe transport over a target the test controls | Admin command coverage is limited. |
| QEMU AHCI disk | Nothing for ATA security: QEMU's IDE/AHCI model does not implement the security feature set or HPA | Real hardware only. |
| TCG Opal | No known emulator | Real hardware only. |

## Hardware needed

Buy or borrow by **capability**, and confirm each capability with the listed
command before testing; firmware support varies between revisions of the same
model.

| # | Device | Must support | Confirm with |
|---|---|---|---|
| H1 | SATA hard disk, any size | ATA security feature set, enhanced erase; HPA (Set Max Address) | `hdparm -I /dev/sdX` (Security section; "HPA" in features) |
| H2 | Large SATA hard disk (12 TB or more) | ATA security, with an erase-time estimate in IDENTIFY words 89/90 | `hdparm -I` shows "…min for SECURITY ERASE UNIT" |
| H3 | SATA SSD | ATA security; ideally also the ATA SANITIZE feature set | `hdparm -I` (Security; "SANITIZE feature set") |
| H4 | SATA or NVMe SSD that is a TCG Opal 2.0 self-encrypting drive, with a readable PSID label | Opal SSC, Locking feature, media encryption | `sedutil-cli --scan` shows `2` (Opal 2); `drivewipe` lists it as SED |
| H5 | NVMe SSD with Sanitize | SANICAP block erase and crypto erase | `nvme id-ctrl /dev/nvme0 -H` (sanicap) |
| H6 | NVMe SSD without Sanitize, with Format crypto erase | Format NVM, FNA crypto erase supported | `nvme id-ctrl -H` (fna, sanicap = 0) |
| H7 | NVMe SSD with more than one LBA format (512 and 4096) | Multiple LBAF entries | `nvme id-ns /dev/nvme0n1 -H` |
| H8 | USB-to-SATA bridge with SAT passthrough (UAS) | ATA PASS-THROUGH(16) | `hdparm -I` works through it |
| H9 | USB-to-SATA bridge without passthrough | none (the refusal path) | `hdparm -I` fails |
| H10 | USB-to-NVMe bridge | NVMe passthrough over SCSI, if any | `nvme list` / `smartctl -d sntrealtek` etc. |
| H11 | Switchable power for the drive under test (powered dock or SATA power switch) | Cutting drive power mid-erase | — |

Hosts:

| # | Host | Needed for |
|---|---|---|
| P1 | Linux PC with a native AHCI SATA port and an M.2 NVMe slot | Every Linux path; the live image |
| P2 | Windows 11 PC (same ports; may be P1 dual-booted) | Windows NVMe Sanitize; that ATA/Format are *not* offered |
| P3 | Windows 10 PC or install (may be P1) | That neither NVMe Format nor Sanitize is offered |
| P4 | WinPE USB built from the Windows ADK, booted on P1 | Windows ATA Secure Erase and NVMe Format under WinPE |
| P5 | Apple Silicon Mac with a Thunderbolt NVMe enclosure | macOS NVMe via nvme-cli. Never test against the Mac's internal SSD |
| P6 | PC whose firmware sends SECURITY FREEZE LOCK at boot (most do) | Frozen-drive refusal and the live image's suspend/resume unfreeze |

## Test runs

Every run: start from a drive filled with a known pattern, run DriveWipe, read
the JSON report, then independently read back sample sectors with `dd`/`hexdump`
and confirm the pattern is gone. Record the report's `sanitization_level`,
`verification_method` and notes.

| ID | Hardware | Host | Method | Expected |
|---|---|---|---|---|
| T1 | H1 | P1 | `ata-erase`, `ata-erase-enhanced` | Success, level Purge, markers all gone, security disabled afterwards (`hdparm -I`: "not enabled") |
| T2 | H1 with an HPA set (`hdparm -N p<n>`) | P1 | `ata-erase` | HPA removed before the erase; hidden sectors read as erased |
| T3 | H1, HPA that cannot be removed (DCO-locked) | P1 | any | Result has no sanitization level and says why |
| T4 | H1 | P1 | `ata-erase`, power cut during ERASE UNIT | Drive comes back with security enabled; `hdparm --user-master u --security-disable AutoATAWindowsString12345678901` recovers it; DriveWipe's error text named that command |
| T5 | H2 | P1 | `ata-erase` | Timeout chosen from the drive's estimate; erase completes without a timeout |
| T6 | H3 | P1 | `ata-erase`, `drivewipe-secure-sata-ssd` | Level Clear (flash), never Purge |
| T7 | H3 frozen at boot | P6 | `ata-erase` | Refused as frozen, with unfreeze guidance; live image unfreezes it |
| T8 | H4 | P1 | `tcg-opal` | Purge; markers unreadable or random; drive back in Manufactured-Inactive (`sedutil-cli --query`) |
| T9 | H4, power cut between take-ownership and revert | P1 | `tcg-opal` re-run | Second run detects DriveWipe's temporary SID and finishes the revert |
| T10 | H4 owned by another password | P1 | `tcg-opal` | Refused, pointing at PSID revert |
| T11 | H5 | P1 | `nvme-sanitize-block`, `-crypto`, `-overwrite`, `nist-800-88-purge` | Purge; progress moves; markers gone |
| T12 | H5 | P1 | Sanitize, then a second Sanitize while the first runs | Second refused with "sanitize in progress" |
| T13 | H6 | P1 | `nvme-sanitize-*` | Refused before any command is sent (capability check) |
| T14 | H6 | P1 | `nvme-format-crypto`, `nist-800-88-purge` | Purge via Format crypto erase |
| T15 | H7 formatted 4096 | P1 | `nvme-format-user` | Namespace still 4096-byte sectors afterwards |
| T16 | H5 | P2 | `nvme-sanitize-block` | Works on Windows 11 |
| T17 | H5, H1 | P2, P3 | method list | Windows 11: Sanitize offered, Format and ATA not. Windows 10: none offered. Requesting one prints the WinPE guidance |
| T18 | H1, H6 | P4 | `ata-erase`, `nvme-format-crypto` | Both work under WinPE with Microsoft's password |
| T19 | H5 or H6 in enclosure | P5 | `nvme-format-crypto`, `nvme-sanitize-*` | nvme-cli transport works, or fails with a clear message (see open questions) |
| T20 | H3 behind H8 | P1 | `drivewipe-secure-usb`, `ata-erase` | USB warning; ATA path works or is refused cleanly; never reports Purge from an overwrite |
| T21 | H3 behind H9 | P1 | `ata-erase` | Refused before anything is written |
| T22 | H5 behind H10 | P1 | `nvme-*` | Refused cleanly, or works; never a false success |
| T23 | any | P1 | Resume: unplug mid-pass, replug, `drivewipe resume` | Resumes only on the same drive; random pass resumes byte-identically and verifies |
| T24 | two drives with identical blank serials behind H8 | P1 | Start a wipe on one, interrupt, wipe the other | No resume across drives |

## Open questions only hardware can answer

1. **WinPE password padding.** Microsoft documents the string
   `AutoATAWindowsString12345678901` but not whether the 32-byte field is
   zero- or space-padded. DriveWipe zero-pads (hdparm's layout). T18 settles it.
2. **Which IOCTL StorAHCI honours under WinPE.** The documentation does not name
   `IOCTL_ATA_PASS_THROUGH`, which DriveWipe uses. T18 settles it.
3. **nvme-cli on macOS.** macOS has no public NVMe admin passthrough; whether
   `nvme admin-passthru` reaches an NVMe drive in a Thunderbolt enclosure at all
   is unconfirmed. T19 settles it. If it cannot, macOS firmware erase should be
   withdrawn in favour of the live image.
4. **Reads after a crypto erase.** Some drives return read errors instead of data
   for blocks whose key was destroyed. DriveWipe currently counts an unreadable
   marker block as a verification failure (the safe direction: a false failure,
   never a false pass). If a drive in T8 or T11 does this, decide whether
   "unreadable after crypto erase" may count as erased, and document why.
5. **Sanitize progress on Windows.** Whether the Sanitize Status log, read with
   `IOCTL_STORAGE_QUERY_PROPERTY`, updates while a sanitize runs. T16 settles it.
6. **USB bridges.** Which common bridge chips pass ATA PASS-THROUGH and TRIM.
   Record chip and firmware for every bridge tested.

## Results log

| Date | Test | Hardware (model, firmware) | Host (OS, build) | DriveWipe version | Result | Notes |
|---|---|---|---|---|---|---|
| | | | | | | |
