//! ATA Secure Erase firmware commands.
//!
//! The erase sequence is implemented once, against the small `AtaDevice`
//! trait, and driven by a platform passthrough:
//! - **Linux:** SCSI ATA PASS-THROUGH(16) CDB via the `SG_IO` ioctl
//! - **Windows:** `IOCTL_ATA_PASS_THROUGH` with `ATA_PASS_THROUGH_EX`
//! - **macOS:** not supported (no reliable ATA passthrough)
//!
//! Sequence (ACS-3 §7.40–7.46, Security feature set):
//! 1. IDENTIFY DEVICE — the drive's *current* security state is authoritative;
//!    the state recorded at enumeration time may be stale.
//! 2. SECURITY SET PASSWORD (user) with a fixed, documented temporary password.
//! 3. SECURITY ERASE PREPARE — must immediately precede ERASE UNIT, or the
//!    drive aborts the erase.
//! 4. SECURITY ERASE UNIT (normal or enhanced).
//! 5. IDENTIFY DEVICE again — a successful erase leaves security disabled.
//!
//! If any step after the password was set fails, DriveWipe issues
//! SECURITY DISABLE PASSWORD so the drive is not left protected by a password
//! the owner does not know. If even that fails, the error says exactly how to
//! remove the password by hand.

use async_trait::async_trait;
use crossbeam_channel::Sender;
use uuid::Uuid;

use crate::error::{DriveWipeError, Result};
use crate::progress::ProgressEvent;
use crate::types::{AtaSecurityState, DriveInfo, DriveType, SanitizationLevel, Transport};

use super::FirmwareWipe;

// ── Command set ──────────────────────────────────────────────────────────────

/// IDENTIFY DEVICE
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const ATA_CMD_IDENTIFY: u8 = 0xEC;
/// SECURITY SET PASSWORD
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const ATA_CMD_SEC_SET_PASS: u8 = 0xF1;
/// SECURITY ERASE PREPARE
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const ATA_CMD_SEC_ERASE_PREPARE: u8 = 0xF3;
/// SECURITY ERASE UNIT
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const ATA_CMD_SEC_ERASE_UNIT: u8 = 0xF4;
/// SECURITY DISABLE PASSWORD
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const ATA_CMD_SEC_DISABLE_PASS: u8 = 0xF6;

/// The temporary user password DriveWipe sets for the duration of an erase.
///
/// This is the string Microsoft's storage driver requires before it lets an
/// ATA Security erase through under WinPE, and the same password is used on
/// every platform so that one recovery command always works. It is fixed and
/// published so that a drive left protected after a power loss mid-erase can
/// always be recovered:
/// `hdparm --user-master u --security-disable AutoATAWindowsString12345678901 /dev/sdX`.
/// The bytes are zero-padded to 32, exactly as hdparm pads them.
pub const ATA_TEMP_PASSWORD: &str = "AutoATAWindowsString12345678901";

/// ATA sector / password block size.
const ATA_BLOCK: usize = 512;

/// Timeout for the short security commands.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const SHORT_TIMEOUT_SECS: u32 = 30;

/// Never wait less than this for ERASE UNIT.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const MIN_ERASE_TIMEOUT_SECS: u32 = 2 * 60 * 60;
/// Never wait more than this for ERASE UNIT.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const MAX_ERASE_TIMEOUT_SECS: u32 = 10 * 24 * 60 * 60;
/// Conservative sustained media rate used when the drive gives no estimate or
/// an estimate that is too short to be believable.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const WORST_CASE_BYTES_PER_SEC: u64 = 40 * 1000 * 1000;

// ── Passthrough abstraction ─────────────────────────────────────────────────

/// Data phase of an ATA command.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
pub(crate) enum AtaData<'a> {
    None,
    In(&'a mut [u8; ATA_BLOCK]),
    Out(&'a [u8; ATA_BLOCK]),
}

/// A single 28-bit ATA command. The security feature set never uses the
/// Features register, so transports leave it zero.
#[derive(Debug, Clone, Copy)]
#[cfg(any(target_os = "linux", target_os = "windows", test))]
pub(crate) struct AtaCommand {
    pub command: u8,
    pub count: u8,
    pub timeout_secs: u32,
}

#[cfg(any(target_os = "linux", target_os = "windows", test))]
impl AtaCommand {
    fn new(command: u8, timeout_secs: u32) -> Self {
        Self {
            command,
            count: 0,
            timeout_secs,
        }
    }
}

/// Why an ATA command did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(any(target_os = "linux", target_os = "windows", test))]
pub(crate) enum AtaFailure {
    /// The drive executed the command and reported an error.
    Device { status: u8, error: u8 },
    /// The command never reached the drive or its completion was not readable.
    Transport(String),
}

#[cfg(any(target_os = "linux", target_os = "windows", test))]
impl std::fmt::Display for AtaFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Device { status, error } => {
                write!(
                    f,
                    "drive reported an error (status {status:#04x}, error {error:#04x}"
                )?;
                if error & 0x04 != 0 {
                    write!(f, ", command aborted")?;
                }
                if status & 0x20 != 0 {
                    write!(f, ", device fault")?;
                }
                write!(f, ")")
            }
            Self::Transport(msg) => write!(f, "{msg}"),
        }
    }
}

/// Anything that can execute an ATA command: a real passthrough or a fake.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
pub(crate) trait AtaDevice {
    fn execute(
        &mut self,
        cmd: &AtaCommand,
        data: AtaData<'_>,
    ) -> std::result::Result<(), AtaFailure>;
}

// ── IDENTIFY DEVICE parsing ─────────────────────────────────────────────────

/// Security-relevant fields of IDENTIFY DEVICE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtaSecurityStatus {
    pub supported: bool,
    pub enabled: bool,
    pub locked: bool,
    pub frozen: bool,
    pub count_expired: bool,
    pub enhanced_supported: bool,
    /// Drive's own estimate for a normal erase, in minutes (None = not given).
    pub normal_erase_minutes: Option<u32>,
    /// Drive's own estimate for an enhanced erase, in minutes.
    pub enhanced_erase_minutes: Option<u32>,
}

impl AtaSecurityStatus {
    pub fn parse(id: &[u8; ATA_BLOCK]) -> Self {
        let word = |n: usize| u16::from_le_bytes([id[n * 2], id[n * 2 + 1]]);
        let w82 = word(82);
        let w128 = word(128);
        // Words 82 and 128 are invalid when 0x0000 or 0xFFFF.
        let valid = |w: u16| w != 0 && w != 0xFFFF;
        let supported = valid(w82) && w82 & 0x0002 != 0 && valid(w128) && w128 & 0x0001 != 0;
        let bit = |b: u16| supported && w128 & b != 0;
        Self {
            supported,
            enabled: bit(0x0002),
            locked: bit(0x0004),
            frozen: bit(0x0008),
            count_expired: bit(0x0010),
            enhanced_supported: bit(0x0020),
            normal_erase_minutes: erase_time_minutes(word(89)),
            enhanced_erase_minutes: erase_time_minutes(word(90)),
        }
    }

    /// The coarse state used by [`DriveInfo`].
    pub fn state(&self) -> AtaSecurityState {
        if !self.supported {
            AtaSecurityState::NotSupported
        } else if self.count_expired {
            AtaSecurityState::CountExpired
        } else if self.locked {
            AtaSecurityState::Locked
        } else if self.frozen {
            AtaSecurityState::Frozen
        } else if self.enabled {
            AtaSecurityState::Enabled
        } else {
            AtaSecurityState::Disabled
        }
    }
}

/// Decode IDENTIFY words 89/90 (ACS-3 §7.12.7.40). The unit is two minutes.
/// Bit 15 selects the extended format (bits 14:0) over the short one
/// (bits 7:0, where 255 means "more than 508 minutes").
fn erase_time_minutes(w: u16) -> Option<u32> {
    let units = if w & 0x8000 != 0 {
        u32::from(w & 0x7FFF)
    } else {
        u32::from(w & 0x00FF)
    };
    (units != 0).then_some(units * 2)
}

/// How long to wait for ERASE UNIT before the host gives up on it.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn erase_timeout_secs(status: &AtaSecurityStatus, enhanced: bool, capacity: u64) -> u32 {
    let estimate = if enhanced {
        status.enhanced_erase_minutes
    } else {
        status.normal_erase_minutes
    };
    let from_drive = estimate.map_or(0, |m| u64::from(m) * 60 * 2);
    let from_capacity = capacity / WORST_CASE_BYTES_PER_SEC;
    let secs = from_drive.max(from_capacity);
    secs.clamp(
        u64::from(MIN_ERASE_TIMEOUT_SECS),
        u64::from(MAX_ERASE_TIMEOUT_SECS),
    ) as u32
}

/// Build the 512-byte data block for SET PASSWORD / ERASE UNIT / DISABLE.
///
/// Word 0 bit 0 selects the user password (0); bit 1 requests enhanced erase
/// (ERASE UNIT only); word 0 bit 8 = 0 sets master-password capability High
/// (SET PASSWORD only). Words 1–16 hold the password, zero padded.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn password_block(enhanced: bool) -> [u8; ATA_BLOCK] {
    let mut block = [0u8; ATA_BLOCK];
    if enhanced {
        block[0] = 0x02;
    }
    let pwd = ATA_TEMP_PASSWORD.as_bytes();
    block[2..2 + pwd.len()].copy_from_slice(pwd);
    block
}

#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn identify(dev: &mut dyn AtaDevice) -> std::result::Result<AtaSecurityStatus, AtaFailure> {
    let mut buf = [0u8; ATA_BLOCK];
    let mut cmd = AtaCommand::new(ATA_CMD_IDENTIFY, SHORT_TIMEOUT_SECS);
    cmd.count = 1;
    dev.execute(&cmd, AtaData::In(&mut buf))?;
    Ok(AtaSecurityStatus::parse(&buf))
}

#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn security_out(
    dev: &mut dyn AtaDevice,
    command: u8,
    block: &[u8; ATA_BLOCK],
    timeout_secs: u32,
) -> std::result::Result<(), AtaFailure> {
    let mut cmd = AtaCommand::new(command, timeout_secs);
    cmd.count = 1;
    dev.execute(&cmd, AtaData::Out(block))
}

/// Remove DriveWipe's temporary password after a failure.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn remove_temp_password(dev: &mut dyn AtaDevice) -> std::result::Result<(), AtaFailure> {
    security_out(
        dev,
        ATA_CMD_SEC_DISABLE_PASS,
        &password_block(false),
        SHORT_TIMEOUT_SECS,
    )?;
    let after = identify(dev)?;
    if after.enabled {
        return Err(AtaFailure::Transport(
            "DISABLE PASSWORD completed but the drive still reports security enabled".into(),
        ));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn recovery_hint() -> String {
    format!(
        "The drive may still be protected by DriveWipe's temporary ATA user password \
         \"{ATA_TEMP_PASSWORD}\". Remove it before the next power cycle with: \
         hdparm --user-master u --security-disable {ATA_TEMP_PASSWORD} <device>"
    )
}

/// Fail after the temporary password was set: clean up, then report both.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn fail_with_cleanup(dev: &mut dyn AtaDevice, what: &str, cause: AtaFailure) -> DriveWipeError {
    let reason = match remove_temp_password(dev) {
        Ok(()) => format!("{what} failed: {cause}. The temporary password was removed."),
        Err(cleanup) => format!(
            "{what} failed: {cause}. Removing the temporary password also failed: {cleanup}. {}",
            recovery_hint()
        ),
    };
    DriveWipeError::FirmwareError { reason }
}

/// Read the drive's security state and confirm the erase can start. Sends
/// only IDENTIFY DEVICE, so nothing on the drive changes.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn probe_security_erase(
    dev: &mut dyn AtaDevice,
    enhanced: bool,
    label: &str,
) -> Result<AtaSecurityStatus> {
    let status = identify(dev).map_err(|e| DriveWipeError::FirmwareError {
        reason: format!("IDENTIFY DEVICE failed before {label}: {e}"),
    })?;

    if !status.supported {
        return Err(DriveWipeError::FirmwareNotSupported {
            reason: "drive does not implement the ATA Security feature set".into(),
        });
    }
    if status.frozen {
        return Err(DriveWipeError::AtaSecurityFrozen);
    }
    if status.locked {
        return Err(DriveWipeError::AtaSecurityLocked);
    }
    if status.count_expired {
        return Err(DriveWipeError::FirmwareError {
            reason: "the drive's security password attempt counter is exhausted; \
                     power-cycle the drive and retry"
                .into(),
        });
    }
    if enhanced && !status.enhanced_supported {
        return Err(DriveWipeError::FirmwareNotSupported {
            reason: "drive does not support enhanced security erase".into(),
        });
    }
    Ok(status)
}

/// The complete Secure Erase sequence, independent of platform.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
pub(crate) fn run_security_erase(
    dev: &mut dyn AtaDevice,
    enhanced: bool,
    capacity: u64,
    on_progress: &mut dyn FnMut(f32),
) -> Result<()> {
    let label = if enhanced {
        "ATA Enhanced Secure Erase"
    } else {
        "ATA Secure Erase"
    };

    let status = probe_security_erase(dev, enhanced, label)?;

    let timeout = erase_timeout_secs(&status, enhanced, capacity);
    on_progress(0.0);

    // Step 1: set the temporary user password. Nothing has changed if this fails.
    security_out(
        dev,
        ATA_CMD_SEC_SET_PASS,
        &password_block(false),
        SHORT_TIMEOUT_SECS,
    )
    .map_err(|e| DriveWipeError::FirmwareError {
        reason: format!("SECURITY SET PASSWORD failed: {e}"),
    })?;
    on_progress(2.0);

    // Step 2: ERASE PREPARE, immediately followed by ERASE UNIT.
    if let Err(e) = dev.execute(
        &AtaCommand::new(ATA_CMD_SEC_ERASE_PREPARE, SHORT_TIMEOUT_SECS),
        AtaData::None,
    ) {
        return Err(fail_with_cleanup(dev, "SECURITY ERASE PREPARE", e));
    }
    on_progress(5.0);

    if let Err(e) = security_out(
        dev,
        ATA_CMD_SEC_ERASE_UNIT,
        &password_block(enhanced),
        timeout,
    ) {
        return Err(fail_with_cleanup(dev, "SECURITY ERASE UNIT", e));
    }
    on_progress(98.0);

    // Step 3: a completed erase leaves the security feature set disabled.
    match identify(dev) {
        Ok(after) if !after.enabled => {}
        Ok(_) => {
            return Err(fail_with_cleanup(
                dev,
                label,
                AtaFailure::Transport(
                    "the drive reported success but kept its password set, which a \
                     completed erase never does; the erase cannot be trusted"
                        .into(),
                ),
            ));
        }
        Err(e) => {
            return Err(DriveWipeError::FirmwareError {
                reason: format!(
                    "{label} completed but the drive could not be re-identified: {e}. {}",
                    recovery_hint()
                ),
            });
        }
    }

    on_progress(100.0);
    Ok(())
}

/// Read the drive's current ATA security state, if the platform can ask it.
///
/// Used at enumeration time so that ATA Secure Erase is offered only for
/// drives that can actually perform it. Returns `None` when the drive could
/// not be queried (no privileges, no passthrough, not an ATA device).
pub fn query_security(drive_path: &std::path::Path) -> Option<AtaSecurityStatus> {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        let mut dev = platform::open(drive_path).ok()?;
        identify(&mut dev).ok()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = drive_path;
        None
    }
}

// ── Public method types ─────────────────────────────────────────────────────

/// NIST SP 800-88 Rev. 1 lists ATA SECURITY ERASE UNIT as Purge for hard
/// disks. On flash, implementations vary too much to be trusted for Purge, so
/// it is credited as Clear there; SANITIZE or crypto erase are the Purge paths.
fn ata_level(drive: &DriveInfo) -> SanitizationLevel {
    if drive.drive_type == DriveType::Hdd {
        SanitizationLevel::Purge
    } else {
        SanitizationLevel::Clear
    }
}

fn ata_is_supported(drive: &DriveInfo) -> bool {
    drive.transport == Transport::Sata
        && matches!(
            drive.ata_security,
            AtaSecurityState::Disabled | AtaSecurityState::Enabled
        )
        && platform_allows_security_erase()
}

/// Why ATA Secure Erase cannot run on `drive`.
fn ata_unsupported_reason(drive: &DriveInfo) -> String {
    let path = drive.path.display();
    if drive.transport != Transport::Sata {
        return format!(
            "ATA Secure Erase needs a SATA drive on a SATA port; {path} is attached over {}",
            drive.transport
        );
    }
    match drive.ata_security {
        AtaSecurityState::Frozen => format!(
            "{path} is security-frozen: the firmware froze it at boot. Suspend and resume the \
             computer, or boot the DriveWipe live image, which unfreezes drives automatically"
        ),
        AtaSecurityState::Locked => {
            format!("{path} is locked by an ATA password; unlock it with that password first")
        }
        AtaSecurityState::CountExpired => {
            format!("{path} has refused too many wrong passwords; power-cycle it and try again")
        }
        AtaSecurityState::NotSupported => {
            format!("{path} does not report the ATA security feature set (or could not be queried)")
        }
        AtaSecurityState::Disabled | AtaSecurityState::Enabled => {
            #[cfg(target_os = "windows")]
            if !platform_allows_security_erase() {
                return super::windows_env::ATA_REFUSAL.to_string();
            }
            format!("ATA Secure Erase is not available on this platform for {path}")
        }
    }
}

/// Windows 8 and later refuse ATA Security commands outside WinPE.
fn platform_allows_security_erase() -> bool {
    #[cfg(target_os = "windows")]
    {
        super::windows_env::current().allows_ata_security()
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

/// Ask the drive, with IDENTIFY DEVICE only, whether the erase can start.
fn ata_probe(drive: &DriveInfo, enhanced: bool) -> Result<()> {
    #[cfg(target_os = "windows")]
    if !platform_allows_security_erase() {
        return Err(DriveWipeError::PlatformNotSupported(
            super::windows_env::ATA_REFUSAL.into(),
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        let mut dev = platform::open(&drive.path)?;
        probe_security_erase(&mut dev, enhanced, "ATA Secure Erase").map(|_| ())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (drive, enhanced);
        Err(DriveWipeError::PlatformNotSupported(
            "ATA Secure Erase is not supported on this platform (no reliable ATA passthrough)"
                .into(),
        ))
    }
}

async fn ata_execute(
    drive: &DriveInfo,
    session_id: Uuid,
    progress_tx: &Sender<ProgressEvent>,
    enhanced: bool,
) -> Result<()> {
    let drive = drive.clone();
    let progress_tx = progress_tx.clone();
    tokio::task::spawn_blocking(move || {
        let _ = progress_tx.send(ProgressEvent::FirmwareEraseStarted {
            session_id,
            method_name: if enhanced {
                "ATA Enhanced Secure Erase".into()
            } else {
                "ATA Secure Erase".into()
            },
        });
        let mut report = |percent: f32| {
            let _ = progress_tx.send(ProgressEvent::FirmwareEraseProgress {
                session_id,
                percent,
            });
        };
        #[cfg(target_os = "windows")]
        if !platform_allows_security_erase() {
            return Err(DriveWipeError::PlatformNotSupported(
                super::windows_env::ATA_REFUSAL.into(),
            ));
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            let mut dev = platform::open(&drive.path)?;
            run_security_erase(&mut dev, enhanced, drive.capacity, &mut report)
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (&drive, &mut report);
            Err(DriveWipeError::PlatformNotSupported(
                "ATA Secure Erase is not supported on this platform (no reliable ATA passthrough)"
                    .into(),
            ))
        }
    })
    .await
    .map_err(|e| DriveWipeError::IoGeneric(std::io::Error::other(e.to_string())))?
}

/// ATA SECURITY ERASE UNIT -- normal mode.
///
/// The drive controller overwrites all user-accessible sectors. Requires the
/// ATA security feature set to be supported and not frozen or locked.
pub struct AtaSecureErase;

#[async_trait]
impl FirmwareWipe for AtaSecureErase {
    fn id(&self) -> &str {
        "ata-erase"
    }

    fn name(&self) -> &str {
        "ATA Secure Erase"
    }

    fn description(&self) -> &str {
        "ATA SECURITY ERASE UNIT (normal) — drive-controller overwrite of all sectors"
    }

    fn is_supported(&self, drive: &DriveInfo) -> bool {
        ata_is_supported(drive)
    }

    fn unsupported_reason(&self, drive: &DriveInfo) -> String {
        ata_unsupported_reason(drive)
    }

    fn probe(&self, drive: &DriveInfo) -> Result<()> {
        ata_probe(drive, false)
    }

    fn sanitization_level(&self, drive: &DriveInfo) -> SanitizationLevel {
        ata_level(drive)
    }

    async fn execute(
        &self,
        drive: &DriveInfo,
        session_id: Uuid,
        progress_tx: &Sender<ProgressEvent>,
    ) -> Result<()> {
        ata_execute(drive, session_id, progress_tx, false).await
    }
}

/// ATA SECURITY ERASE UNIT -- enhanced mode.
///
/// The enhanced variant also covers reallocated sectors and vendor-specific
/// areas. On self-encrypting drives it typically rotates the media key.
pub struct AtaEnhancedSecureErase;

#[async_trait]
impl FirmwareWipe for AtaEnhancedSecureErase {
    fn id(&self) -> &str {
        "ata-erase-enhanced"
    }

    fn name(&self) -> &str {
        "ATA Enhanced Secure Erase"
    }

    fn description(&self) -> &str {
        "ATA SECURITY ERASE UNIT (enhanced) — includes reallocated sectors and vendor areas"
    }

    fn is_supported(&self, drive: &DriveInfo) -> bool {
        ata_is_supported(drive)
    }

    fn unsupported_reason(&self, drive: &DriveInfo) -> String {
        ata_unsupported_reason(drive)
    }

    fn probe(&self, drive: &DriveInfo) -> Result<()> {
        ata_probe(drive, true)
    }

    fn sanitization_level(&self, drive: &DriveInfo) -> SanitizationLevel {
        ata_level(drive)
    }

    async fn execute(
        &self,
        drive: &DriveInfo,
        session_id: Uuid,
        progress_tx: &Sender<ProgressEvent>,
    ) -> Result<()> {
        ata_execute(drive, session_id, progress_tx, true).await
    }
}

// ── SAT sense decoding (Linux SG_IO) ────────────────────────────────────────

/// Extract the ATA STATUS and ERROR registers from SCSI sense data returned
/// for an ATA PASS-THROUGH command (SAT-4 §12.2.2.6 / §12.2.2.7).
#[cfg(any(target_os = "linux", test))]
fn ata_registers_from_sense(sense: &[u8]) -> Option<(u8, u8)> {
    let response = sense.first()? & 0x7F;
    match response {
        // Descriptor format: look for the ATA Status Return descriptor (0x09).
        0x72 | 0x73 => {
            let add_len = usize::from(*sense.get(7)?);
            let end = (8 + add_len).min(sense.len());
            let mut i = 8;
            while i + 1 < end {
                let code = sense[i];
                let len = usize::from(sense[i + 1]);
                if code == 0x09 && len >= 0x0C && i + 13 < sense.len() {
                    return Some((sense[i + 13], sense[i + 3]));
                }
                i += 2 + len;
            }
            None
        }
        // Fixed format: INFORMATION bytes carry ERROR (3) and STATUS (4).
        0x70 | 0x71 if sense.len() > 6 => Some((sense[4], sense[3])),
        _ => None,
    }
}

// ── Linux implementation ─────────────────────────────────────────────────────

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::os::unix::io::AsRawFd;

    const SG_IO: u32 = 0x2285;
    const ATA_16: u8 = 0x85;
    const PROTO_NON_DATA: u8 = 3;
    const PROTO_PIO_IN: u8 = 4;
    const PROTO_PIO_OUT: u8 = 5;
    const SG_DXFER_NONE: i32 = -1;
    const SG_DXFER_TO_DEV: i32 = -2;
    const SG_DXFER_FROM_DEV: i32 = -3;
    const CHECK_CONDITION: u8 = 0x02;
    const DRIVER_SENSE: u16 = 0x08;

    #[repr(C)]
    struct SgIoHdr {
        interface_id: i32,
        dxfer_direction: i32,
        cmd_len: u8,
        mx_sb_len: u8,
        iovec_count: u16,
        dxfer_len: u32,
        dxferp: *mut u8,
        cmdp: *const u8,
        sbp: *mut u8,
        timeout: u32,
        flags: u32,
        pack_id: i32,
        usr_ptr: *mut u8,
        status: u8,
        masked_status: u8,
        msg_status: u8,
        sb_len_wr: u8,
        host_status: u16,
        driver_status: u16,
        resid: i32,
        duration: u32,
        info: u32,
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(std::mem::size_of::<SgIoHdr>() == 88);

    pub(crate) struct SgAta {
        file: std::fs::File,
        path: String,
    }

    pub(crate) fn open(path: &std::path::Path) -> Result<SgAta> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    DriveWipeError::InsufficientPrivileges {
                        message: format!("Cannot open {} — run as root", path.display()),
                    }
                } else {
                    DriveWipeError::Io {
                        path: path.to_path_buf(),
                        source: e,
                    }
                }
            })?;
        Ok(SgAta {
            file,
            path: path.display().to_string(),
        })
    }

    impl AtaDevice for SgAta {
        fn execute(
            &mut self,
            cmd: &AtaCommand,
            data: AtaData<'_>,
        ) -> std::result::Result<(), AtaFailure> {
            let mut sense = [0u8; 32];
            let mut cdb = [0u8; 16];
            cdb[0] = ATA_16;
            cdb[6] = cmd.count;
            cdb[14] = cmd.command;

            // Byte 2: T_DIR (bit 3), BYTE_BLOCK (bit 2), T_LENGTH = sector
            // count field (2) in bits 1:0.
            let (direction, len, ptr) = match data {
                AtaData::None => {
                    cdb[1] = PROTO_NON_DATA << 1;
                    (SG_DXFER_NONE, 0u32, std::ptr::null_mut())
                }
                AtaData::In(buf) => {
                    cdb[1] = PROTO_PIO_IN << 1;
                    cdb[2] = 0x0E;
                    (SG_DXFER_FROM_DEV, buf.len() as u32, buf.as_mut_ptr())
                }
                AtaData::Out(buf) => {
                    cdb[1] = PROTO_PIO_OUT << 1;
                    cdb[2] = 0x06;
                    // SG_IO never writes through a TO_DEV buffer.
                    (SG_DXFER_TO_DEV, buf.len() as u32, buf.as_ptr() as *mut u8)
                }
            };

            let mut hdr: SgIoHdr = unsafe { std::mem::zeroed() };
            hdr.interface_id = i32::from(b'S');
            hdr.dxfer_direction = direction;
            hdr.cmd_len = 16;
            hdr.mx_sb_len = sense.len() as u8;
            hdr.dxfer_len = len;
            hdr.dxferp = ptr;
            hdr.cmdp = cdb.as_ptr();
            hdr.sbp = sense.as_mut_ptr();
            hdr.timeout = cmd.timeout_secs.saturating_mul(1000);

            // SAFETY: hdr points at live buffers of the stated lengths for the
            // duration of the call.
            let ret = unsafe { libc::ioctl(self.file.as_raw_fd(), SG_IO as _, &mut hdr) };
            if ret < 0 {
                return Err(AtaFailure::Transport(format!(
                    "SG_IO on {} failed for ATA command {:#04x}: {}",
                    self.path,
                    cmd.command,
                    std::io::Error::last_os_error()
                )));
            }
            if hdr.host_status != 0 || hdr.driver_status & !DRIVER_SENSE != 0 {
                return Err(AtaFailure::Transport(format!(
                    "ATA command {:#04x} on {} did not complete (host {:#x}, driver {:#x})",
                    cmd.command, self.path, hdr.host_status, hdr.driver_status
                )));
            }
            match hdr.status {
                0 => Ok(()),
                CHECK_CONDITION => {
                    let written = usize::from(hdr.sb_len_wr).min(sense.len());
                    match ata_registers_from_sense(&sense[..written]) {
                        Some((status, error)) if status & 0x21 != 0 => {
                            Err(AtaFailure::Device { status, error })
                        }
                        // Sense with a clean ATA status: informational only.
                        Some(_) => Ok(()),
                        None => Err(AtaFailure::Transport(format!(
                            "ATA command {:#04x} on {} failed (sense {:02x?})",
                            cmd.command,
                            self.path,
                            &sense[..written]
                        ))),
                    }
                }
                other => Err(AtaFailure::Transport(format!(
                    "ATA command {:#04x} on {} returned SCSI status {other:#04x}",
                    cmd.command, self.path
                ))),
            }
        }
    }
}

// ── Windows implementation ───────────────────────────────────────────────────

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::mem;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::core::PCWSTR;

    /// CTL_CODE(IOCTL_SCSI_BASE, 0x040B, METHOD_BUFFERED, FILE_READ|FILE_WRITE)
    const IOCTL_ATA_PASS_THROUGH: u32 = 0x0004_D02C;

    // ntddscsi.h
    const ATA_FLAGS_DRDY_REQUIRED: u16 = 0x01;
    const ATA_FLAGS_DATA_IN: u16 = 0x02;
    const ATA_FLAGS_DATA_OUT: u16 = 0x04;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct AtaPassThroughEx {
        Length: u16,
        AtaFlags: u16,
        PathId: u8,
        TargetId: u8,
        Lun: u8,
        ReservedAsUchar: u8,
        DataTransferLength: u32,
        TimeOutValue: u32,
        ReservedAsUlong: u32,
        DataBufferOffset: usize,
        PreviousTaskFile: [u8; 8],
        CurrentTaskFile: [u8; 8],
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(mem::size_of::<AtaPassThroughEx>() == 48);
    #[cfg(target_pointer_width = "32")]
    const _: () = assert!(mem::size_of::<AtaPassThroughEx>() == 40);

    #[repr(C)]
    struct AtaPassThroughExWithData {
        header: AtaPassThroughEx,
        data: [u8; ATA_BLOCK],
    }

    pub(crate) struct WinAta {
        handle: HANDLE,
    }

    impl Drop for WinAta {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }

    pub(crate) fn open(path: &std::path::Path) -> Result<WinAta> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (0x8000_0000u32 | 0x4000_0000u32).into(), // GENERIC_READ | GENERIC_WRITE
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                Default::default(),
                None,
            )
        }
        .map_err(|e| DriveWipeError::FirmwareError {
            reason: format!("Failed to open {}: {e}", path.display()),
        })?;
        Ok(WinAta { handle })
    }

    impl AtaDevice for WinAta {
        fn execute(
            &mut self,
            cmd: &AtaCommand,
            data: AtaData<'_>,
        ) -> std::result::Result<(), AtaFailure> {
            let mut buf: AtaPassThroughExWithData = unsafe { mem::zeroed() };
            buf.header.Length = mem::size_of::<AtaPassThroughEx>() as u16;
            buf.header.TimeOutValue = cmd.timeout_secs;
            buf.header.AtaFlags = ATA_FLAGS_DRDY_REQUIRED;

            let has_data = !matches!(data, AtaData::None);
            match &data {
                AtaData::None => {}
                AtaData::In(_) => buf.header.AtaFlags |= ATA_FLAGS_DATA_IN,
                AtaData::Out(block) => {
                    buf.header.AtaFlags |= ATA_FLAGS_DATA_OUT;
                    buf.data = **block;
                }
            }
            if has_data {
                buf.header.DataTransferLength = ATA_BLOCK as u32;
                buf.header.DataBufferOffset = mem::offset_of!(AtaPassThroughExWithData, data);
            }

            // CurrentTaskFile: Features, SectorCount, LBA low/mid/high,
            // Device, Command, Reserved. On return [0] = Error, [6] = Status.
            buf.header.CurrentTaskFile[1] = cmd.count;
            buf.header.CurrentTaskFile[6] = cmd.command;

            let size = if has_data {
                mem::size_of::<AtaPassThroughExWithData>()
            } else {
                mem::size_of::<AtaPassThroughEx>()
            } as u32;

            let mut returned = 0u32;
            unsafe {
                DeviceIoControl(
                    self.handle,
                    IOCTL_ATA_PASS_THROUGH,
                    Some(&buf as *const _ as *const _),
                    size,
                    Some(&mut buf as *mut _ as *mut _),
                    size,
                    Some(&mut returned),
                    None,
                )
            }
            .map_err(|e| {
                AtaFailure::Transport(format!(
                    "IOCTL_ATA_PASS_THROUGH failed for ATA command {:#04x}: {e}",
                    cmd.command
                ))
            })?;

            let status = buf.header.CurrentTaskFile[6];
            let error = buf.header.CurrentTaskFile[0];
            if status & 0x21 != 0 {
                return Err(AtaFailure::Device { status, error });
            }
            if let AtaData::In(out) = data {
                *out = buf.data;
            }
            Ok(())
        }
    }
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// A drive that follows the ACS-3 Security feature set state machine.
    struct FakeDrive {
        supported: bool,
        enhanced_supported: bool,
        frozen: bool,
        locked: bool,
        count_expired: bool,
        password: Option<[u8; 32]>,
        prepared: bool,
        erased: Option<bool>, // Some(enhanced)
        fail_set: bool,
        fail_prepare: bool,
        fail_erase: bool,
        fail_disable: bool,
        fail_identify: bool,
        keeps_password_after_erase: bool,
        normal_minutes_word: u16,
        log: Vec<u8>,
        erase_timeout_secs: Option<u32>,
    }

    impl Default for FakeDrive {
        fn default() -> Self {
            Self {
                supported: true,
                enhanced_supported: true,
                frozen: false,
                locked: false,
                count_expired: false,
                password: None,
                prepared: false,
                erased: None,
                fail_set: false,
                fail_prepare: false,
                fail_erase: false,
                fail_disable: false,
                fail_identify: false,
                keeps_password_after_erase: false,
                normal_minutes_word: 0,
                log: Vec::new(),
                erase_timeout_secs: None,
            }
        }
    }

    const ABORT: AtaFailure = AtaFailure::Device {
        status: 0x51,
        error: 0x04,
    };

    impl FakeDrive {
        fn identify_data(&self) -> [u8; ATA_BLOCK] {
            let mut id = [0u8; ATA_BLOCK];
            let mut put = |w: usize, v: u16| id[w * 2..w * 2 + 2].copy_from_slice(&v.to_le_bytes());
            put(82, if self.supported { 0x7402 } else { 0x7400 });
            let mut w128 = 0u16;
            if self.supported {
                w128 |= 0x0001;
                if self.password.is_some() {
                    w128 |= 0x0002;
                }
                if self.locked {
                    w128 |= 0x0004;
                }
                if self.frozen {
                    w128 |= 0x0008;
                }
                if self.count_expired {
                    w128 |= 0x0010;
                }
                if self.enhanced_supported {
                    w128 |= 0x0020;
                }
            }
            put(128, w128);
            put(89, self.normal_minutes_word);
            id
        }

        fn pwd(block: &[u8; ATA_BLOCK]) -> [u8; 32] {
            let mut p = [0u8; 32];
            p.copy_from_slice(&block[2..34]);
            p
        }
    }

    impl AtaDevice for FakeDrive {
        fn execute(
            &mut self,
            cmd: &AtaCommand,
            data: AtaData<'_>,
        ) -> std::result::Result<(), AtaFailure> {
            self.log.push(cmd.command);
            if cmd.command == ATA_CMD_SEC_ERASE_UNIT {
                self.erase_timeout_secs = Some(cmd.timeout_secs);
            } else {
                // Every other security command completes in seconds.
                assert_eq!(cmd.timeout_secs, SHORT_TIMEOUT_SECS, "{:#x}", cmd.command);
            }
            let prepared = std::mem::replace(&mut self.prepared, false);
            match (cmd.command, data) {
                (ATA_CMD_IDENTIFY, AtaData::In(buf)) => {
                    if self.fail_identify {
                        return Err(AtaFailure::Transport("no response".into()));
                    }
                    *buf = self.identify_data();
                    Ok(())
                }
                (ATA_CMD_SEC_SET_PASS, AtaData::Out(block)) => {
                    if self.fail_set || self.frozen || self.locked {
                        return Err(ABORT);
                    }
                    self.password = Some(Self::pwd(block));
                    Ok(())
                }
                (ATA_CMD_SEC_ERASE_PREPARE, AtaData::None) => {
                    if self.fail_prepare || self.frozen {
                        return Err(ABORT);
                    }
                    self.prepared = true;
                    Ok(())
                }
                (ATA_CMD_SEC_ERASE_UNIT, AtaData::Out(block)) => {
                    // ACS-3: aborted unless immediately preceded by PREPARE.
                    if !prepared || self.fail_erase {
                        return Err(ABORT);
                    }
                    if self.password.is_some() && self.password != Some(Self::pwd(block)) {
                        return Err(ABORT);
                    }
                    let enhanced = block[0] & 0x02 != 0;
                    if enhanced && !self.enhanced_supported {
                        return Err(ABORT);
                    }
                    self.erased = Some(enhanced);
                    if !self.keeps_password_after_erase {
                        self.password = None;
                    }
                    Ok(())
                }
                (ATA_CMD_SEC_DISABLE_PASS, AtaData::Out(block)) => {
                    if self.fail_disable || self.frozen || self.locked {
                        return Err(ABORT);
                    }
                    if self.password != Some(Self::pwd(block)) {
                        return Err(ABORT);
                    }
                    self.password = None;
                    Ok(())
                }
                _ => Err(ABORT),
            }
        }
    }

    fn erase(drive: &mut FakeDrive, enhanced: bool) -> Result<()> {
        run_security_erase(drive, enhanced, 500_000_000_000, &mut |_| {})
    }

    #[test]
    fn normal_erase_issues_prepare_immediately_before_erase() {
        let mut d = FakeDrive::default();
        erase(&mut d, false).unwrap();
        assert_eq!(
            d.log,
            vec![
                ATA_CMD_IDENTIFY,
                ATA_CMD_SEC_SET_PASS,
                ATA_CMD_SEC_ERASE_PREPARE,
                ATA_CMD_SEC_ERASE_UNIT,
                ATA_CMD_IDENTIFY
            ]
        );
        assert_eq!(d.erased, Some(false));
        assert!(d.password.is_none());
    }

    #[test]
    fn enhanced_erase_sets_enhanced_bit() {
        let mut d = FakeDrive::default();
        erase(&mut d, true).unwrap();
        assert_eq!(d.erased, Some(true));
    }

    #[test]
    fn enhanced_refused_before_touching_drive_when_unsupported() {
        let mut d = FakeDrive {
            enhanced_supported: false,
            ..Default::default()
        };
        let err = erase(&mut d, true).unwrap_err();
        assert!(matches!(err, DriveWipeError::FirmwareNotSupported { .. }));
        assert_eq!(d.log, vec![ATA_CMD_IDENTIFY]);
        assert!(d.password.is_none());
    }

    #[test]
    fn frozen_locked_expired_and_unsupported_are_refused_without_side_effects() {
        type Check = fn(&DriveWipeError) -> bool;
        let cases: [(FakeDrive, Check); 4] = [
            (
                FakeDrive {
                    frozen: true,
                    ..Default::default()
                },
                |e| matches!(e, DriveWipeError::AtaSecurityFrozen),
            ),
            (
                FakeDrive {
                    locked: true,
                    password: Some([1; 32]),
                    ..Default::default()
                },
                |e| matches!(e, DriveWipeError::AtaSecurityLocked),
            ),
            (
                FakeDrive {
                    count_expired: true,
                    ..Default::default()
                },
                |e| matches!(e, DriveWipeError::FirmwareError { .. }),
            ),
            (
                FakeDrive {
                    supported: false,
                    ..Default::default()
                },
                |e| matches!(e, DriveWipeError::FirmwareNotSupported { .. }),
            ),
        ];
        for (mut d, check) in cases {
            let err = erase(&mut d, false).unwrap_err();
            assert!(check(&err), "unexpected error {err:?}");
            assert_eq!(d.log, vec![ATA_CMD_IDENTIFY]);
        }
    }

    #[test]
    fn identify_failure_sends_nothing_else() {
        let mut d = FakeDrive {
            fail_identify: true,
            ..Default::default()
        };
        assert!(erase(&mut d, false).is_err());
        assert_eq!(d.log, vec![ATA_CMD_IDENTIFY]);
    }

    #[test]
    fn set_password_failure_is_an_error() {
        let mut d = FakeDrive {
            fail_set: true,
            ..Default::default()
        };
        assert!(erase(&mut d, false).is_err());
        assert!(d.password.is_none());
        assert_eq!(d.erased, None);
    }

    #[test]
    fn failed_prepare_removes_temporary_password() {
        let mut d = FakeDrive {
            fail_prepare: true,
            ..Default::default()
        };
        let err = erase(&mut d, false).unwrap_err().to_string();
        assert!(err.contains("ERASE PREPARE"), "{err}");
        assert!(err.contains("removed"), "{err}");
        assert!(d.password.is_none());
        assert_eq!(d.erased, None);
    }

    #[test]
    fn failed_erase_removes_temporary_password() {
        let mut d = FakeDrive {
            fail_erase: true,
            ..Default::default()
        };
        let err = erase(&mut d, false).unwrap_err().to_string();
        assert!(err.contains("ERASE UNIT"), "{err}");
        assert!(d.password.is_none(), "drive left with a password");
        assert!(d.log.contains(&ATA_CMD_SEC_DISABLE_PASS));
    }

    #[test]
    fn failed_cleanup_tells_user_how_to_recover() {
        let mut d = FakeDrive {
            fail_erase: true,
            fail_disable: true,
            ..Default::default()
        };
        let err = erase(&mut d, false).unwrap_err().to_string();
        assert!(
            err.contains("hdparm --user-master u --security-disable"),
            "{err}"
        );
        assert!(err.contains(ATA_TEMP_PASSWORD), "{err}");
    }

    #[test]
    fn erase_that_leaves_password_set_is_not_trusted() {
        let mut d = FakeDrive {
            keeps_password_after_erase: true,
            ..Default::default()
        };
        let err = erase(&mut d, false).unwrap_err().to_string();
        assert!(err.contains("cannot be trusted"), "{err}");
        assert!(d.password.is_none(), "cleanup should remove the password");
    }

    #[test]
    fn password_block_matches_hdparm_layout() {
        let b = password_block(false);
        assert_eq!(b[0], 0);
        assert_eq!(b[1], 0);
        // Microsoft's WinPE password, 31 bytes, zero-padded to 32.
        assert_eq!(&b[2..33], b"AutoATAWindowsString12345678901");
        assert!(b[33..].iter().all(|&x| x == 0));
        assert_eq!(password_block(true)[0], 0x02);
    }

    #[test]
    fn erase_time_words_are_two_minute_units() {
        assert_eq!(erase_time_minutes(0), None);
        assert_eq!(erase_time_minutes(30), Some(60));
        assert_eq!(erase_time_minutes(0x00FF), Some(510));
        assert_eq!(erase_time_minutes(0x8000 | 1000), Some(2000));
        // Short format ignores bits 14:8.
        assert_eq!(erase_time_minutes(0x0105), Some(10));
    }

    #[test]
    fn erase_timeout_covers_big_slow_drives() {
        let status = AtaSecurityStatus::parse(&FakeDrive::default().identify_data());
        // 24 TB HDD with no estimate: capacity-based, beyond the old fixed 12 h.
        let t = erase_timeout_secs(&status, false, 24_000_000_000_000);
        assert_eq!(t, 600_000);
        // Small drive: never below the floor.
        assert_eq!(
            erase_timeout_secs(&status, false, 1_000_000),
            MIN_ERASE_TIMEOUT_SECS
        );
        // Drive estimate (2 × 1000 min) wins when larger.
        let mut d = FakeDrive {
            normal_minutes_word: 0x8000 | 500,
            ..Default::default()
        };
        d.supported = true;
        let s = AtaSecurityStatus::parse(&d.identify_data());
        assert_eq!(erase_timeout_secs(&s, false, 1_000_000), 1000 * 60 * 2);
    }

    #[test]
    fn erase_unit_is_sent_with_the_long_timeout() {
        // 1000-minute estimate on a small drive: the estimate decides.
        let mut d = FakeDrive {
            normal_minutes_word: 0x8000 | 500,
            ..Default::default()
        };
        run_security_erase(&mut d, false, 1_000_000, &mut |_| {}).unwrap();
        assert_eq!(d.erase_timeout_secs, Some(1000 * 60 * 2));
        // No estimate on a 24 TB drive: the capacity decides.
        let mut d = FakeDrive::default();
        run_security_erase(&mut d, false, 24_000_000_000_000, &mut |_| {}).unwrap();
        assert_eq!(d.erase_timeout_secs, Some(600_000));
    }

    #[test]
    fn identify_parse_rejects_invalid_words() {
        let mut id = [0xFFu8; ATA_BLOCK];
        assert!(!AtaSecurityStatus::parse(&id).supported);
        id = [0u8; ATA_BLOCK];
        assert_eq!(
            AtaSecurityStatus::parse(&id).state(),
            AtaSecurityState::NotSupported
        );
    }

    #[test]
    fn sense_descriptor_and_fixed_formats_decode() {
        // Descriptor format with ATA Status Return descriptor.
        let mut s = vec![0x72, 0x0B, 0x00, 0x1D, 0, 0, 0, 14];
        let mut desc = [0u8; 14];
        desc[0] = 0x09;
        desc[1] = 0x0C;
        desc[3] = 0x04; // error: ABRT
        desc[13] = 0x51; // status: DRDY|DSC|ERR
        s.extend_from_slice(&desc);
        assert_eq!(ata_registers_from_sense(&s), Some((0x51, 0x04)));

        // Fixed format.
        let f = [
            0x70, 0, 0x0B, 0x04, 0x51, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert_eq!(ata_registers_from_sense(&f), Some((0x51, 0x04)));

        assert_eq!(ata_registers_from_sense(&[]), None);
        assert_eq!(ata_registers_from_sense(&[0x72, 0, 0, 0, 0, 0, 0, 0]), None);
    }
}
