//! NIST SP 800-88 Purge.
//!
//! Purge has to reach storage the host cannot address (spare, remapped and
//! overprovisioned blocks), so a host overwrite never qualifies on flash and
//! only Clear on any medium. This method runs the strongest Purge-level
//! device command the drive offers and fails, rather than quietly degrading to
//! an overwrite, when the drive offers none.
//!
//! Candidates, in order (each only when the drive supports it):
//! - NVMe: Sanitize Block Erase, Sanitize Crypto Erase, Sanitize Overwrite,
//!   Format with cryptographic erase
//! - Self-encrypting drives: TCG Opal revert (crypto erase)
//! - SATA hard disks: ATA Enhanced Secure Erase, ATA Secure Erase
//!
//! The session verifies the result by marker sampling, like every firmware
//! erase.

use async_trait::async_trait;
use crossbeam_channel::Sender;
use uuid::Uuid;

use super::crypto_erase::TcgOpalCryptoErase;
use super::firmware::{FirmwareWipe, ata, nvme};
use super::patterns::{PatternGenerator, ZeroFill};
use super::{StageReport, WipeMethod};
use crate::error::{DriveWipeError, Result};
use crate::progress::ProgressEvent;
use crate::types::{DriveInfo, SanitizationLevel};

static CANDIDATES: [&dyn FirmwareWipe; 7] = [
    &nvme::NvmeSanitizeBlock,
    &nvme::NvmeSanitizeCrypto,
    &nvme::NvmeSanitizeOverwrite,
    &nvme::NvmeFormatCrypto,
    &TcgOpalCryptoErase,
    &ata::AtaEnhancedSecureErase,
    &ata::AtaSecureErase,
];

/// The Purge-level commands this drive claims to support, in preference order.
pub fn purge_candidates(drive: &DriveInfo) -> Vec<&'static dyn FirmwareWipe> {
    CANDIDATES
        .iter()
        .copied()
        .filter(|fw| {
            fw.is_supported(drive) && fw.sanitization_level(drive) == SanitizationLevel::Purge
        })
        .collect()
}

fn no_purge_command(drive: &DriveInfo) -> DriveWipeError {
    DriveWipeError::FirmwareNotSupported {
        reason: format!(
            "{} offers no Purge-level command DriveWipe can issue here (no NVMe Sanitize or \
             crypto Format, no TCG Opal, and not a SATA hard disk with ATA Secure Erase, or \
             the operating system blocks them). A host overwrite reaches Clear only; use \
             nist-800-88-clear, boot the DriveWipe live image, or destroy the device if Purge \
             is required.",
            drive.path.display()
        ),
    }
}

/// NIST SP 800-88 Purge through a device sanitize command.
pub struct Nist80088PurgeMethod;

#[async_trait]
impl WipeMethod for Nist80088PurgeMethod {
    fn id(&self) -> &str {
        "nist-800-88-purge"
    }

    fn name(&self) -> &str {
        "NIST SP 800-88 Purge"
    }

    fn description(&self) -> &str {
        "NIST SP 800-88 Purge: the drive's own sanitize or cryptographic erase \
         (NVMe Sanitize/crypto Format, TCG Opal revert, or ATA Secure Erase on hard disks), \
         verified by marker sampling. Fails if the drive offers no Purge-level command."
    }

    fn pass_count(&self) -> u32 {
        1
    }

    fn pattern_for_pass(&self, _pass: u32) -> Box<dyn PatternGenerator + Send> {
        // Never used: firmware methods skip the host write loop.
        Box::new(ZeroFill)
    }

    fn includes_verification(&self) -> bool {
        true
    }

    fn is_firmware(&self) -> bool {
        true
    }

    /// At least one Purge command must be confirmed by the drive itself
    /// before marker verification writes anything.
    fn firmware_preflight(&self, drive: &DriveInfo) -> Result<()> {
        let candidates = purge_candidates(drive);
        if candidates.is_empty() {
            return Err(no_purge_command(drive));
        }
        let mut refusals = Vec::new();
        for fw in candidates {
            match fw.probe(drive) {
                Ok(()) => return Ok(()),
                Err(e) => refusals.push(format!("{}: {e}", fw.name())),
            }
        }
        Err(DriveWipeError::FirmwareNotSupported {
            reason: format!(
                "no Purge-level command was accepted by {} ({})",
                drive.path.display(),
                refusals.join("; ")
            ),
        })
    }

    fn sanitization_level(&self, drive: &DriveInfo) -> SanitizationLevel {
        if purge_candidates(drive).is_empty() {
            SanitizationLevel::None
        } else {
            SanitizationLevel::Purge
        }
    }

    async fn execute_firmware(
        &self,
        drive: &DriveInfo,
        session_id: Uuid,
        progress_tx: &Sender<ProgressEvent>,
    ) -> Option<Result<StageReport>> {
        let candidates = purge_candidates(drive);
        if candidates.is_empty() {
            return Some(Err(no_purge_command(drive)));
        }

        let mut report = StageReport::default();
        for fw in candidates {
            // Skip commands the drive already says it cannot perform.
            if let Err(e) = fw.probe(drive) {
                report
                    .warnings
                    .push(format!("{} not attempted: {e}", fw.name()));
                continue;
            }
            match fw.execute(drive, session_id, progress_tx).await {
                Ok(()) => {
                    report
                        .notes
                        .push(format!("Purge performed with {}", fw.name()));
                    report.firmware_level = Some(SanitizationLevel::Purge);
                    return Some(Ok(report));
                }
                Err(e) => report
                    .warnings
                    .push(format!("{} did not complete: {e}", fw.name())),
            }
        }

        Some(Err(DriveWipeError::FirmwareError {
            reason: format!(
                "every Purge-level command failed: {}",
                report.warnings.join("; ")
            ),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AtaSecurityState, DriveType, HiddenAreaInfo, Transport};

    fn drive(drive_type: DriveType, transport: Transport) -> DriveInfo {
        DriveInfo {
            path: "/dev/test".into(),
            model: "Test".into(),
            serial: "SN1".into(),
            firmware_rev: "1".into(),
            capacity: 1 << 30,
            block_size: 512,
            physical_block_size: None,
            drive_type,
            transport,
            is_boot_drive: false,
            is_removable: false,
            ata_security: AtaSecurityState::NotSupported,
            hidden_areas: HiddenAreaInfo::default(),
            supports_trim: false,
            is_sed: false,
            smart_healthy: None,
            partition_table: None,
            partition_count: 0,
        }
    }

    #[test]
    fn nvme_prefers_sanitize_and_excludes_user_data_format() {
        let d = drive(DriveType::Nvme, Transport::Nvme);
        let ids: Vec<_> = purge_candidates(&d).iter().map(|f| f.id()).collect();
        assert!(!ids.contains(&"nvme-format-user"));
        #[cfg(not(target_os = "windows"))]
        assert_eq!(ids[0], "nvme-sanitize-block");
        // Windows passes only what its NVMe driver allows here.
        #[cfg(target_os = "windows")]
        {
            use crate::wipe::firmware::nvme::NvmeOp;
            let env = crate::wipe::firmware::windows_env::current();
            assert_eq!(
                ids.contains(&"nvme-sanitize-block"),
                env.allows_nvme(NvmeOp::Sanitize { sanact: 2 })
            );
            assert_eq!(ids.contains(&"nvme-format-crypto"), env.winpe);
        }
        let expected = if ids.is_empty() {
            SanitizationLevel::None
        } else {
            SanitizationLevel::Purge
        };
        assert_eq!(Nist80088PurgeMethod.sanitization_level(&d), expected);
    }

    #[test]
    fn sata_ssd_without_opal_has_no_purge() {
        let mut d = drive(DriveType::Ssd, Transport::Sata);
        d.ata_security = AtaSecurityState::Disabled;
        assert!(purge_candidates(&d).is_empty());
        assert_eq!(
            Nist80088PurgeMethod.sanitization_level(&d),
            SanitizationLevel::None
        );
    }

    #[test]
    fn sata_hdd_with_security_uses_ata_erase() {
        let mut d = drive(DriveType::Hdd, Transport::Sata);
        d.ata_security = AtaSecurityState::Disabled;
        let ids: Vec<_> = purge_candidates(&d).iter().map(|f| f.id()).collect();
        #[cfg(not(target_os = "windows"))]
        assert_eq!(ids, ["ata-erase-enhanced", "ata-erase"]);
        // Outside WinPE, Windows refuses ATA Security commands.
        #[cfg(target_os = "windows")]
        assert_eq!(
            ids.is_empty(),
            !crate::wipe::firmware::windows_env::current().allows_ata_security()
        );
    }

    #[test]
    fn opal_sed_uses_crypto_erase() {
        let mut d = drive(DriveType::Ssd, Transport::Sata);
        d.is_sed = true;
        let ids: Vec<_> = purge_candidates(&d).iter().map(|f| f.id()).collect();
        let expected: &[&str] = if cfg!(target_os = "linux") {
            &["tcg-opal"]
        } else {
            &[]
        };
        assert_eq!(ids, expected);
    }

    #[tokio::test]
    async fn usb_stick_fails_instead_of_claiming_purge() {
        let d = drive(DriveType::Unknown, Transport::Usb);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let res = Nist80088PurgeMethod
            .execute_firmware(&d, Uuid::new_v4(), &tx)
            .await
            .unwrap();
        let err = res.unwrap_err().to_string();
        assert!(err.contains("Clear only"), "{err}");
    }
}
