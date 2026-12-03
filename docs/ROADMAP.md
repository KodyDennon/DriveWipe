# DriveWipe roadmap

The goal: DriveWipe is the erasure tool people trust by default, for home users,
IT asset disposition (ITAD) and enterprise fleets alike. That trust has to rest
on what the tool provably does, so every item below ends in something a third
party can check.

Decisions already made by the maintainer:

- **Focus on erasure.** Cloning and partition editing move behind an optional
  build feature; the default build is a sanitization tool.
- **Licence:** MIT OR Apache-2.0 (kernel module GPL-2.0).
- **Compliance claims stay,** backed by code that states the level each wipe
  reached and refuses to overstate it.
- **Live image moves to Debian/Ubuntu** so it boots with Secure Boot enabled.
- **Name stays DriveWipe.**
- **Formal certification:** later, once the hardware matrix has passed.
- **3.0.1** (2026-12-02; 3.0.0 was tagged but not released, and 3.0.2 adds
  the live ISO that 3.0.1's release left out) ships signed reports, refuse-before-write firmware
  checks and the `drive-tools` split. Next, in this order of attention: ATA
  SANITIZE, the Debian live image, and ITAD audit fields (sections 2, 4 and 3).
- **Device tests run on the Linux devbox** (privileged Docker for loop devices,
  QEMU for NVMe), not in WSL on the Windows workstation.

What is already done is in the [changelog](../CHANGELOG.md). What follows is
ordered by how much it improves the trustworthiness of a wipe.

## 1. Prove the firmware paths on real hardware

- Run the [hardware test matrix](dev/hardware-test-matrix.md) and fill in its
  results log. Until a path has passed there, the release notes say it is
  verified in simulation only.
- Answer the matrix's open questions: the WinPE password padding and IOCTL,
  whether nvme-cli works on macOS at all, and how drives read back after a
  crypto erase.
- ~~CI job booting QEMU's emulated NVMe controller~~ and ~~CI build of the
  kernel module~~: done. QEMU 10.2 implements NVMe Format but not Sanitize or
  crypto erase, so those still need real drives.

## 2. Close the remaining Purge gaps

- **ATA SANITIZE** (BLOCK ERASE EXT, CRYPTO SCRAMBLE EXT, OVERWRITE EXT, with
  SANITIZE STATUS EXT polling). This is the Purge path for SATA SSDs; today they
  reach only Clear unless they are Opal drives. Under Windows it is WinPE-only,
  like ATA Security.
- **PSID revert in the TUI.** The CLI has `drivewipe psid-revert`; the
  terminal and desktop interfaces do not yet.
- **TCG Opal on Windows** through `IOCTL_SCSI_PASS_THROUGH` with SECURITY
  PROTOCOL IN/OUT, which Microsoft's NVMe driver passes outside WinPE.
- **NVMe cryptographic Format on Windows outside WinPE** through
  `IOCTL_STORAGE_REINITIALIZE_MEDIA`, which Microsoft documents as the
  supported route for crypto erase.
- **Opal on macOS**, if a passthrough exists; otherwise point Mac users at the
  live image.
- Decide, with evidence from hardware, whether an unreadable block after a
  cryptographic erase counts as erased.

## 3. Certificates people can rely on

- ~~**Signed reports**~~: done (Ed25519, `drivewipe verify-report`,
  per-install or organisation key). Next: sign the PDF itself, so a certificate
  checks on its own without the JSON beside it.
- **Audit fields for ITAD and enterprise:** asset tag, technician, verifier,
  customer, location, chain-of-custody events, and a hash chain linking the
  reports in a batch. Map the fields to what R2v3 and NAID AAA auditors ask for.
- **Device evidence:** the full IDENTIFY / Identify Controller pages and SMART
  data before and after, attached to the report.
- A published report schema with versioning, so other tools can consume it.

## 4. Distribution and supply chain

- **Live image on Debian or Ubuntu** with the distribution's signed shim and
  kernel, so it boots with Secure Boot on. Replaces the Alpine image.
- **Signed releases.** Build-provenance attestations (Sigstore, through GitHub)
  now cover every artifact. Next: make `install.sh` verify one when `gh` is
  present, not only the checksum.
- **Platform code signing:** Windows through SignPath's open-source programme,
  macOS through Developer ID signing and notarisation.
- **Packages:** Debian/Ubuntu and RPM repositories, winget, Homebrew, and a
  Flatpak for the desktop UI.
- SBOM with every release, and reproducible builds.

## 5. Scope and product

- ~~Move clone and partition editing behind an optional `drive-tools`
  feature~~: done.
- Clone images use AES-256-CTR without authentication, so a modified image is
  not detected. Move to an authenticated mode (AES-GCM or a per-chunk MAC)
  with a new image version.
- Fleet mode: wipe many drives in parallel from the live image, with a network
  report sink.
- Claim the DriveWipe listing on rottenwifi.com once the hardware matrix has
  passed, so the review reflects what the tool now does.

## 6. Dependency hygiene

- `lru` 0.16.4 (RUSTSEC-2026-0253, unsound) comes in through `iced_wgpu` →
  `cryoglyph`; update when iced moves to a fixed release.
- `block` 0.1.6 (macOS GUI) is flagged for future Rust incompatibility.
- Unmaintained: `chrono`, `paste`, `pin-utils`, `ttf-parser`, `zvariant`,
  `zbus_names`. Replace where a maintained alternative exists.

## 7. Certification (later)

After the hardware matrix passes and signed reports ship, evaluate independent
testing, such as an ADISA product claims test or a NIST-referenced lab
evaluation, and record the outcome in the README.
