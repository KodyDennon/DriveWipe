# Security Policy

## Reporting Vulnerabilities

If you discover a security vulnerability in DriveWipe, please report it responsibly:

1. **Do not** open a public GitHub issue for security vulnerabilities
2. Use [GitHub Security Advisories](https://github.com/KodyDennon/DriveWipe/security/advisories/new) to report privately, or email the maintainers directly
3. Include steps to reproduce, if possible
4. Allow reasonable time for a fix before public disclosure

## Scope

Security concerns for DriveWipe include:

- **Bypasses of safety checks** (e.g., wiping boot drive, skipping confirmation)
- **Data leakage** (e.g., sensitive data in logs, reports, or temporary files)
- **Insufficient erasure** (e.g., patterns not written correctly, sectors skipped)
- **Privilege escalation** from the tool
- **Cryptographic weaknesses** in the PRNG or crypto erase implementations

## Design Principles

- The AES-256-CTR PRNG is seeded from the OS CSPRNG and uses hardware AES-NI acceleration
- Sensitive memory (keys, patterns) is zeroized on drop using the `zeroize` crate
- The tool refuses to operate without elevated privileges
- Boot drive detection prevents accidental self-destruction (Linux: `/proc/mounts`, macOS: `/sbin/mount`, Windows: `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`)
- Multi-step confirmation prevents accidental data loss
- All operations are logged for audit purposes

## Firmware Wipe Security

- **ATA Secure Erase** sets the temporary user password `AutoATAWindowsString12345678901` for the erase (the password Microsoft's driver requires under WinPE, used on every platform so one recovery command always works) and removes it afterwards, including after every failure. If power is lost mid-erase the drive may stay password-protected; recover it with `hdparm --user-master u --security-disable AutoATAWindowsString12345678901 <device>`. The password is fixed and published so that recovery is always possible. An erase that leaves the password set is reported as failed.
- **ATA security state** is checked before issuing erase commands. Frozen drives are rejected with guidance to suspend/resume the system. Locked drives are rejected.
- **NVMe Sanitize** operations are asynchronous at the firmware level. The tool reads the Sanitize Status log for progress, and treats a sanitize that never starts, or ends in failure, as an error. A sanitize interrupted by power loss resumes in the drive's firmware at next power-on; the drive is unusable until it finishes.
- **Every firmware erase is verified** by marker sampling (see `docs/user/wipe-methods.md`); a surviving marker fails the wipe.
- **TCG Opal crypto erase** (Linux) takes ownership with the drive's MSID, activates the Locking SP and reverts the TPer, destroying every media key. A drive whose SID is owned by someone else needs a PSID revert using the PSID printed on its label (until DriveWipe exposes this, use `sedutil-cli --PSIDrevert <PSID> <device>`); the tool cannot bypass drive ownership. If interrupted, finish it with `sedutil-cli -n --revertTPer DriveWipeTmpPwd <device>`.
- **Windows restrictions**: Microsoft's in-box drivers pass ATA Security erase only under WinPE, NVMe Format only under WinPE, and NVMe Sanitize only under WinPE or on Windows 11 / Windows Server 2022 and later. DriveWipe detects the environment and offers only what will be passed through; for anything else, boot the DriveWipe live image.
- **macOS ATA limitation**: ATA Secure Erase is intentionally not supported on macOS due to the lack of a reliable ATA passthrough mechanism. NVMe commands on macOS go through `nvme-cli` (`nvme admin-passthru`); without it, boot the live image.
- **USB bridge warning**: Firmware commands (ATA/NVMe/TCG Opal) may fail or behave unpredictably through USB-to-SATA/NVMe bridge adapters. The tool warns users when USB-attached drives are detected.
