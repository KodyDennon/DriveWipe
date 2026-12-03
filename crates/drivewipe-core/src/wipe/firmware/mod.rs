//! Firmware-level drive erase commands.
//!
//! This module defines the [`FirmwareWipe`] trait for operations that delegate
//! erasure to the drive's own controller (ATA Secure Erase, NVMe Format,
//! NVMe Sanitize). Platform-specific ioctl implementations live in the
//! sub-modules.

pub mod ata;
pub mod nvme;
#[cfg(any(target_os = "windows", test))]
pub(crate) mod windows_env;

use async_trait::async_trait;
use crossbeam_channel::Sender;
use uuid::Uuid;

use crate::error::Result;
use crate::progress::ProgressEvent;
use crate::types::{DriveInfo, SanitizationLevel};

/// A firmware-level erase command executed by the drive controller.
///
/// Unlike software overwrite methods, firmware wipes cannot be observed at the
/// byte level from the host -- the drive's controller is responsible for the
/// actual data destruction.
#[async_trait]
pub trait FirmwareWipe: Send + Sync {
    /// Machine-readable identifier (e.g. `"ata-erase"`).
    fn id(&self) -> &str;

    /// Human-readable name shown in the UI and reports.
    fn name(&self) -> &str;

    /// Longer description of what this firmware command does.
    fn description(&self) -> &str;

    /// Returns `true` if this erase command is likely to succeed on the given
    /// drive, based on transport type and security state.
    fn is_supported(&self, drive: &DriveInfo) -> bool;

    /// Why this command cannot run on `drive`, shown when it is requested
    /// anyway. Implementations explain the specific obstacle (wrong
    /// transport, frozen drive, platform restriction) where they know it.
    fn unsupported_reason(&self, drive: &DriveInfo) -> String {
        format!(
            "{} cannot run on {} ({} {})",
            self.name(),
            drive.path.display(),
            drive.transport,
            drive.drive_type
        )
    }

    /// Ask the drive, without changing anything on it, whether it will accept
    /// this command: read its identify data or capability pages and check
    /// them. Runs before marker verification writes to the drive, so a
    /// command the drive cannot perform is refused with the drive untouched.
    fn probe(&self, _drive: &DriveInfo) -> Result<()> {
        Ok(())
    }

    /// The NIST SP 800-88 level this command reaches on `drive` when it
    /// completes. Device sanitize and cryptographic erase are Purge.
    fn sanitization_level(&self, _drive: &DriveInfo) -> SanitizationLevel {
        SanitizationLevel::Purge
    }

    /// Issue the firmware erase command.
    ///
    /// Progress updates are sent through `progress_tx`. The implementation
    /// should block until the drive signals completion or an error occurs.
    async fn execute(
        &self,
        drive: &DriveInfo,
        session_id: Uuid,
        progress_tx: &Sender<ProgressEvent>,
    ) -> Result<()>;
}
