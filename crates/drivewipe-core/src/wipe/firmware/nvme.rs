//! NVMe Format and Sanitize firmware commands.
//!
//! Every platform drives the same command sequence, written once against the
//! `NvmeAdmin` trait:
//!
//! 1. **Identify** the controller (and namespace) to confirm the drive actually
//!    implements the requested operation, so an unsupported erase fails up
//!    front with a clear reason instead of being "attempted".
//! 2. **Issue** the Format NVM or Sanitize command and decode the NVMe
//!    completion status. A non-zero status is a rejection, never a success.
//! 3. For Sanitize, **poll** the Sanitize Status log page until it reports
//!    that *this* sanitize finished, failing on a reported failure, on a log
//!    that cannot be read, or on a log that never shows the operation at all.
//!
//! Platform transports:
//! - **Linux:** `NVME_IOCTL_ADMIN_CMD` on the controller character device.
//! - **Windows:** `IOCTL_STORAGE_QUERY_PROPERTY` for Identify and log pages,
//!   `IOCTL_STORAGE_PROTOCOL_COMMAND` for Format and Sanitize.
//! - **macOS:** shells out to `nvme-cli`, if installed.

use std::time::Duration;

use async_trait::async_trait;
use crossbeam_channel::Sender;
use uuid::Uuid;

use crate::error::{DriveWipeError, Result};
use crate::progress::ProgressEvent;
use crate::types::{DriveInfo, SanitizationLevel, Transport};

use super::FirmwareWipe;

// ── NVMe constants ──────────────────────────────────────────────────────────

/// Admin command: Get Log Page.
pub(crate) const OPC_GET_LOG_PAGE: u8 = 0x02;
/// Admin command: Identify.
pub(crate) const OPC_IDENTIFY: u8 = 0x06;
/// Admin command: Format NVM.
pub(crate) const OPC_FORMAT_NVM: u8 = 0x80;
/// Admin command: Sanitize.
pub(crate) const OPC_SANITIZE: u8 = 0x84;

/// Identify CNS: namespace data structure.
const CNS_NAMESPACE: u32 = 0x00;
/// Identify CNS: controller data structure.
const CNS_CONTROLLER: u32 = 0x01;

/// Sanitize actions (CDW10 bits 2:0).
pub(crate) const SANACT_BLOCK_ERASE: u32 = 2;
pub(crate) const SANACT_OVERWRITE: u32 = 3;
pub(crate) const SANACT_CRYPTO_ERASE: u32 = 4;

/// Format NVM Secure Erase Settings (CDW10 bits 11:9).
pub(crate) const SES_USER_DATA: u32 = 1;
pub(crate) const SES_CRYPTO: u32 = 2;

/// Sanitize Status log page identifier.
const LID_SANITIZE_STATUS: u32 = 0x81;

/// NSID meaning "all namespaces" / controller scope.
const NSID_ALL: u32 = 0xFFFF_FFFF;

/// Size of an Identify data structure.
const IDENTIFY_LEN: usize = 4096;
/// Bytes of the Sanitize Status log we read (the defined fields end at 32).
const SANITIZE_LOG_LEN: usize = 512;

/// How long a Format NVM may run before the host gives up waiting. User-data
/// erase on a large drive is a full-media operation.
const FORMAT_TIMEOUT_MS: u32 = 4 * 60 * 60 * 1000;
/// Upper bound on how long we wait for a sanitize when the drive gives no
/// estimate.
const SANITIZE_DEFAULT_MAX_WAIT: Duration = Duration::from_secs(48 * 60 * 60);
/// Consecutive failed log reads tolerated before the sanitize is declared
/// unconfirmed.
const MAX_LOG_READ_FAILURES: u32 = 5;
/// Polls tolerated in which the log still says "never sanitized" after the
/// command was accepted.
const MAX_NEVER_STARTED_POLLS: u32 = 30;

// ── Transport abstraction ───────────────────────────────────────────────────

/// One NVMe admin command, independent of how a platform delivers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AdminCommand {
    pub opcode: u8,
    pub nsid: u32,
    pub cdw10: u32,
    pub cdw11: u32,
    pub timeout_ms: u32,
}

/// Something that can deliver NVMe admin commands to a controller.
///
/// `admin` returns the NVMe completion status field — bits 7:0 Status Code,
/// bits 10:8 Status Code Type, bit 14 Do Not Retry — where `0` means success.
/// An `Err` means the command could not be delivered at all.
pub(crate) trait NvmeAdmin {
    fn admin(&mut self, cmd: &AdminCommand, data: Option<&mut [u8]>) -> std::io::Result<u32>;
}

/// Turn an NVMe completion status into a `Result`, explaining the common
/// rejections in words an operator can act on.
pub(crate) fn check_status(what: &str, status: u32) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    let sc = status & 0xFF;
    let sct = (status >> 8) & 0x7;
    let meaning = match (sct, sc) {
        (0, 0x01) => "invalid command opcode — the drive does not implement this command",
        (0, 0x02) => "invalid field in command — the drive does not support these parameters",
        (0, 0x0B) => "invalid namespace or format",
        (0, 0x1C) => "sanitize failed",
        (0, 0x1D) => "a sanitize operation is already in progress",
        (0, 0x20) => "the namespace is write protected",
        (1, 0x0A) => "invalid format — the requested LBA format is not supported",
        (1, 0x23) => "sanitize is prohibited while the persistent memory region is enabled",
        _ => "the drive rejected the command",
    };
    Err(DriveWipeError::FirmwareError {
        reason: format!(
            "{what} was rejected by the drive: NVMe status {status:#06x} \
             (type {sct}, code {sc:#04x}) — {meaning}"
        ),
    })
}

fn le_u16(buf: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([buf[at], buf[at + 1]])
}

fn le_u32(buf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]])
}

// ── Identify ────────────────────────────────────────────────────────────────

/// The Identify Controller fields the erase paths depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ControllerCaps {
    /// OACS bit 1: Format NVM supported.
    pub format_supported: bool,
    /// FNA bit 2: cryptographic erase supported as a Format secure erase.
    pub format_crypto_supported: bool,
    /// SANICAP bit 0: Sanitize crypto erase supported.
    pub sanitize_crypto: bool,
    /// SANICAP bit 1: Sanitize block erase supported.
    pub sanitize_block: bool,
    /// SANICAP bit 2: Sanitize overwrite supported.
    pub sanitize_overwrite: bool,
}

impl ControllerCaps {
    pub(crate) fn parse(id: &[u8]) -> Self {
        let oacs = le_u16(id, 256);
        let fna = id[524];
        let sanicap = le_u32(id, 328);
        Self {
            format_supported: oacs & (1 << 1) != 0,
            format_crypto_supported: fna & (1 << 2) != 0,
            sanitize_crypto: sanicap & 1 != 0,
            sanitize_block: sanicap & (1 << 1) != 0,
            sanitize_overwrite: sanicap & (1 << 2) != 0,
        }
    }

    fn supports_sanitize(&self, sanact: u32) -> bool {
        match sanact {
            SANACT_BLOCK_ERASE => self.sanitize_block,
            SANACT_OVERWRITE => self.sanitize_overwrite,
            SANACT_CRYPTO_ERASE => self.sanitize_crypto,
            _ => false,
        }
    }
}

/// The current format of a namespace, so Format NVM can erase it without
/// silently switching sector size or metadata layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NamespaceFormat {
    /// Index of the LBA format in use (FLBAS bits 3:0 plus 6:5).
    pub lbaf: u32,
    /// Metadata transferred at the end of the LBA (FLBAS bit 4).
    pub mset: bool,
    /// Protection information type (DPS bits 2:0).
    pub pi: u32,
    /// Protection information location (DPS bit 3).
    pub pil: bool,
}

impl NamespaceFormat {
    pub(crate) fn parse(id: &[u8]) -> Self {
        let flbas = id[26] as u32;
        let dps = id[29] as u32;
        Self {
            lbaf: (flbas & 0x0F) | (((flbas >> 5) & 0x3) << 4),
            mset: flbas & (1 << 4) != 0,
            pi: dps & 0x7,
            pil: dps & (1 << 3) != 0,
        }
    }

    /// CDW10 for a Format NVM that keeps this format and applies `ses`.
    pub(crate) fn format_cdw10(&self, ses: u32) -> u32 {
        (self.lbaf & 0x0F)
            | (u32::from(self.mset) << 4)
            | ((self.pi & 0x7) << 5)
            | (u32::from(self.pil) << 8)
            | ((ses & 0x7) << 9)
            | (((self.lbaf >> 4) & 0x3) << 12)
    }
}

fn identify(admin: &mut dyn NvmeAdmin, cns: u32, nsid: u32) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; IDENTIFY_LEN];
    let cmd = AdminCommand {
        opcode: OPC_IDENTIFY,
        nsid,
        cdw10: cns,
        timeout_ms: 30_000,
        ..Default::default()
    };
    let status = admin
        .admin(&cmd, Some(&mut buf))
        .map_err(|e| DriveWipeError::Ioctl {
            operation: "NVMe Identify".into(),
            source: e,
        })?;
    check_status("NVMe Identify", status)?;
    Ok(buf)
}

pub(crate) fn controller_caps(admin: &mut dyn NvmeAdmin) -> Result<ControllerCaps> {
    identify(admin, CNS_CONTROLLER, 0).map(|id| ControllerCaps::parse(&id))
}

// ── Format NVM ──────────────────────────────────────────────────────────────

/// Format a namespace with a secure erase, keeping its current LBA format.
/// Whether the controller advertises what `op` needs. Checked before anything
/// is written to the drive, and again just before the command is issued.
pub(crate) fn check_capability(caps: &ControllerCaps, op: NvmeOp) -> Result<()> {
    let refusal = match op {
        NvmeOp::Format { .. } if !caps.format_supported => {
            "This drive does not implement the NVMe Format NVM command".to_string()
        }
        NvmeOp::Format { ses } if ses == SES_CRYPTO && !caps.format_crypto_supported => {
            "This drive does not support cryptographic erase through Format NVM \
             (Identify Controller FNA bit 2 is clear)"
                .to_string()
        }
        NvmeOp::Sanitize { sanact } if !caps.supports_sanitize(sanact) => format!(
            "This drive does not support NVMe Sanitize action {sanact} \
             (Identify Controller SANICAP does not advertise it)"
        ),
        _ => return Ok(()),
    };
    Err(DriveWipeError::FirmwareNotSupported { reason: refusal })
}

pub(crate) fn run_format(admin: &mut dyn NvmeAdmin, nsid: u32, ses: u32) -> Result<()> {
    check_capability(&controller_caps(admin)?, NvmeOp::Format { ses })?;

    let format = NamespaceFormat::parse(&identify(admin, CNS_NAMESPACE, nsid)?);
    let cmd = AdminCommand {
        opcode: OPC_FORMAT_NVM,
        nsid,
        cdw10: format.format_cdw10(ses),
        timeout_ms: FORMAT_TIMEOUT_MS,
        ..Default::default()
    };
    let status = admin.admin(&cmd, None).map_err(|e| DriveWipeError::Ioctl {
        operation: format!("NVMe Format NVM (SES={ses})"),
        source: e,
    })?;
    check_status(&format!("NVMe Format NVM (SES={ses})"), status)
}

// ── Sanitize ────────────────────────────────────────────────────────────────

/// SSTAT bits 2:0 of the Sanitize Status log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SanitizeState {
    NeverSanitized,
    Completed,
    InProgress,
    Failed,
    /// Completed successfully, with the No-Deallocate After Sanitize setting
    /// in effect.
    CompletedNoDeallocate,
    Unknown(u16),
}

/// The fields of the Sanitize Status log page this module uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SanitizeLog {
    pub sprog: u16,
    pub state: SanitizeState,
    pub scdw10: u32,
    /// Estimated seconds for overwrite, block erase and crypto erase
    /// (`u32::MAX` = no estimate).
    pub estimates: [u32; 3],
}

impl SanitizeLog {
    pub(crate) fn parse(log: &[u8]) -> Self {
        let sstat = le_u16(log, 2);
        let state = match sstat & 0x7 {
            0 => SanitizeState::NeverSanitized,
            1 => SanitizeState::Completed,
            2 => SanitizeState::InProgress,
            3 => SanitizeState::Failed,
            4 => SanitizeState::CompletedNoDeallocate,
            other => SanitizeState::Unknown(other),
        };
        Self {
            sprog: le_u16(log, 0),
            state,
            scdw10: le_u32(log, 4),
            estimates: [le_u32(log, 8), le_u32(log, 12), le_u32(log, 16)],
        }
    }

    pub(crate) fn percent(&self) -> f32 {
        (self.sprog as f32 / 65536.0) * 100.0
    }

    fn estimate_for(&self, sanact: u32) -> Option<Duration> {
        let raw = match sanact {
            SANACT_OVERWRITE => self.estimates[0],
            SANACT_BLOCK_ERASE => self.estimates[1],
            SANACT_CRYPTO_ERASE => self.estimates[2],
            _ => u32::MAX,
        };
        (raw != u32::MAX && raw != 0).then(|| Duration::from_secs(raw as u64))
    }
}

pub(crate) fn read_sanitize_log(admin: &mut dyn NvmeAdmin) -> std::io::Result<Option<SanitizeLog>> {
    let mut buf = vec![0u8; SANITIZE_LOG_LEN];
    let numdl = (SANITIZE_LOG_LEN as u32 / 4) - 1;
    let cmd = AdminCommand {
        opcode: OPC_GET_LOG_PAGE,
        nsid: NSID_ALL,
        cdw10: (numdl << 16) | LID_SANITIZE_STATUS,
        timeout_ms: 5_000,
        ..Default::default()
    };
    let status = admin.admin(&cmd, Some(&mut buf))?;
    if status != 0 {
        return Ok(None);
    }
    Ok(Some(SanitizeLog::parse(&buf)))
}

/// CDW10 for a Sanitize command.
///
/// For overwrite, OWPASS (bits 7:4) is set to one pass — a value of zero
/// would request sixteen — and the pattern is not inverted between passes.
pub(crate) fn sanitize_cdw10(sanact: u32) -> u32 {
    let mut cdw10 = sanact & 0x7;
    if sanact == SANACT_OVERWRITE {
        cdw10 |= 1 << 4;
    }
    cdw10
}

/// Issue a Sanitize and wait for the drive to confirm it completed.
///
/// `sleep` and `on_progress` are injected so the polling loop can be driven
/// by a simulated controller in tests.
pub(crate) fn run_sanitize(
    admin: &mut dyn NvmeAdmin,
    sanact: u32,
    overwrite_pattern: u32,
    sleep: &mut dyn FnMut(Duration),
    on_progress: &mut dyn FnMut(f32),
) -> Result<()> {
    check_capability(&controller_caps(admin)?, NvmeOp::Sanitize { sanact })?;

    let cdw10 = sanitize_cdw10(sanact);
    let cmd = AdminCommand {
        opcode: OPC_SANITIZE,
        nsid: 0,
        cdw10,
        cdw11: if sanact == SANACT_OVERWRITE {
            overwrite_pattern
        } else {
            0
        },
        timeout_ms: 30_000,
    };
    let status = admin.admin(&cmd, None).map_err(|e| DriveWipeError::Ioctl {
        operation: format!("NVMe Sanitize (action {sanact})"),
        source: e,
    })?;
    check_status(&format!("NVMe Sanitize (action {sanact})"), status)?;

    wait_for_sanitize(admin, sanact, sleep, on_progress)
}

fn wait_for_sanitize(
    admin: &mut dyn NvmeAdmin,
    sanact: u32,
    sleep: &mut dyn FnMut(Duration),
    on_progress: &mut dyn FnMut(f32),
) -> Result<()> {
    let poll = Duration::from_secs(1);
    let mut waited = Duration::ZERO;
    let mut max_wait = SANITIZE_DEFAULT_MAX_WAIT;
    let mut read_failures = 0u32;
    let mut never_started = 0u32;

    loop {
        sleep(poll);
        waited += poll;

        let log = match read_sanitize_log(admin) {
            Ok(Some(log)) => {
                read_failures = 0;
                log
            }
            Ok(None) | Err(_) => {
                read_failures += 1;
                if read_failures >= MAX_LOG_READ_FAILURES {
                    return Err(DriveWipeError::FirmwareError {
                        reason: "The drive accepted the Sanitize command but its Sanitize \
                                 Status log could not be read, so completion cannot be \
                                 confirmed"
                            .into(),
                    });
                }
                continue;
            }
        };

        if let Some(estimate) = log.estimate_for(sanact) {
            // Give the drive three times its own estimate, but never less
            // than an hour, before declaring it stuck.
            max_wait = (estimate * 3).max(Duration::from_secs(3600));
        }

        match log.state {
            SanitizeState::InProgress => {
                on_progress(log.percent());
            }
            SanitizeState::Completed | SanitizeState::CompletedNoDeallocate => {
                if log.scdw10 & 0x7 != sanact {
                    return Err(DriveWipeError::FirmwareError {
                        reason: format!(
                            "The Sanitize Status log reports a completed sanitize of a \
                             different kind (action {}) than the one issued (action {sanact})",
                            log.scdw10 & 0x7
                        ),
                    });
                }
                on_progress(100.0);
                return Ok(());
            }
            SanitizeState::Failed => {
                return Err(DriveWipeError::FirmwareError {
                    reason: "The drive reports that the sanitize operation failed. It is now \
                             in sanitize failure mode and will only accept another sanitize \
                             (or an Exit Failure Mode sanitize) until one succeeds"
                        .into(),
                });
            }
            SanitizeState::NeverSanitized => {
                never_started += 1;
                if never_started >= MAX_NEVER_STARTED_POLLS {
                    return Err(DriveWipeError::FirmwareError {
                        reason: "The drive accepted the Sanitize command, but its Sanitize \
                                 Status log never showed the operation running or completing"
                            .into(),
                    });
                }
            }
            SanitizeState::Unknown(raw) => {
                return Err(DriveWipeError::FirmwareError {
                    reason: format!(
                        "Unrecognised sanitize status {raw} in the Sanitize Status log"
                    ),
                });
            }
        }

        if waited >= max_wait {
            return Err(DriveWipeError::FirmwareError {
                reason: format!(
                    "Sanitize did not complete within {} hours",
                    max_wait.as_secs() / 3600
                ),
            });
        }
    }
}

/// Namespace ID addressed by a block-device path such as `/dev/nvme0n2`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn namespace_id_from_path(path: &std::path::Path) -> Option<u32> {
    let s = path.to_string_lossy();
    let idx = s.rfind("nvme")?;
    let rest = &s[idx + 4..];
    let ctrl_end = rest.find(|c: char| !c.is_ascii_digit())?;
    let after = rest[ctrl_end..].strip_prefix('n')?;
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

// ── FirmwareWipe implementations ────────────────────────────────────────────

macro_rules! nvme_method {
    ($ty:ident, $id:literal, $name:literal, $desc:literal, $op:expr) => {
        pub struct $ty;

        #[async_trait]
        impl FirmwareWipe for $ty {
            fn id(&self) -> &str {
                $id
            }
            fn name(&self) -> &str {
                $name
            }
            fn description(&self) -> &str {
                $desc
            }
            fn is_supported(&self, drive: &DriveInfo) -> bool {
                drive.transport == Transport::Nvme && platform::allows($op)
            }
            fn unsupported_reason(&self, drive: &DriveInfo) -> String {
                nvme_unsupported_reason($name, $op, drive)
            }
            fn probe(&self, drive: &DriveInfo) -> Result<()> {
                probe_controller(drive, $op)
            }
            fn sanitization_level(&self, _drive: &DriveInfo) -> SanitizationLevel {
                $op.sanitization_level()
            }
            async fn execute(
                &self,
                drive: &DriveInfo,
                session_id: Uuid,
                progress_tx: &Sender<ProgressEvent>,
            ) -> Result<()> {
                let drive = drive.clone();
                let progress_tx = progress_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = progress_tx.send(ProgressEvent::FirmwareEraseStarted {
                        session_id,
                        method_name: $name.to_string(),
                    });
                    let result = run_on_platform(&drive, $op, &mut |percent| {
                        let _ = progress_tx.send(ProgressEvent::FirmwareEraseProgress {
                            session_id,
                            percent,
                        });
                    });
                    if result.is_ok() {
                        let _ = progress_tx.send(ProgressEvent::FirmwareEraseProgress {
                            session_id,
                            percent: 100.0,
                        });
                    }
                    result
                })
                .await
                .map_err(|e| DriveWipeError::IoGeneric(std::io::Error::other(e.to_string())))?
            }
        }
    };
}

/// Why an NVMe method cannot run on `drive`.
fn nvme_unsupported_reason(name: &str, op: NvmeOp, drive: &DriveInfo) -> String {
    if drive.transport != Transport::Nvme {
        return format!(
            "{name} needs an NVMe drive; {} is attached over {}",
            drive.path.display(),
            drive.transport
        );
    }
    #[cfg(target_os = "windows")]
    {
        let env = super::windows_env::current();
        if !env.allows_nvme(op) {
            return env.nvme_refusal(op).to_string();
        }
    }
    let _ = op;
    format!("{name} is not available on this platform")
}

/// Which NVMe operation to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NvmeOp {
    Format { ses: u32 },
    Sanitize { sanact: u32 },
}

impl NvmeOp {
    /// Sanitize (any action) and the cryptographic Format are Purge. A
    /// user-data Format is credited as Clear: the specification lets a
    /// controller satisfy it without reaching every physical block.
    pub(crate) fn sanitization_level(self) -> SanitizationLevel {
        match self {
            NvmeOp::Format { ses: 1 } => SanitizationLevel::Clear,
            _ => SanitizationLevel::Purge,
        }
    }
}

nvme_method!(
    NvmeFormatUserData,
    "nvme-format-user",
    "NVMe Format (User Data Erase)",
    "NVMe Format NVM with SES=1 — user data erase, keeping the current LBA format",
    NvmeOp::Format { ses: SES_USER_DATA }
);

nvme_method!(
    NvmeFormatCrypto,
    "nvme-format-crypto",
    "NVMe Format (Cryptographic Erase)",
    "NVMe Format NVM with SES=2 — cryptographic erase (media key change)",
    NvmeOp::Format { ses: SES_CRYPTO }
);

nvme_method!(
    NvmeSanitizeBlock,
    "nvme-sanitize-block",
    "NVMe Sanitize (Block Erase)",
    "NVMe Sanitize — block erase of all user data, including unallocated and \
     overprovisioned flash",
    NvmeOp::Sanitize {
        sanact: SANACT_BLOCK_ERASE
    }
);

nvme_method!(
    NvmeSanitizeCrypto,
    "nvme-sanitize-crypto",
    "NVMe Sanitize (Crypto Erase)",
    "NVMe Sanitize — cryptographic erase of all user data (media key change)",
    NvmeOp::Sanitize {
        sanact: SANACT_CRYPTO_ERASE
    }
);

nvme_method!(
    NvmeSanitizeOverwrite,
    "nvme-sanitize-overwrite",
    "NVMe Sanitize (Overwrite)",
    "NVMe Sanitize — controller-managed single-pass zero overwrite of all user data",
    NvmeOp::Sanitize {
        sanact: SANACT_OVERWRITE
    }
);

/// Run `op` against an already-open controller transport.
pub(crate) fn run_op(
    admin: &mut dyn NvmeAdmin,
    nsid: u32,
    op: NvmeOp,
    on_progress: &mut dyn FnMut(f32),
) -> Result<()> {
    match op {
        NvmeOp::Format { ses } => run_format(admin, nsid, ses),
        NvmeOp::Sanitize { sanact } => run_sanitize(
            admin,
            sanact,
            0,
            &mut |d| std::thread::sleep(d),
            on_progress,
        ),
    }
}

// ── Platform dispatch ───────────────────────────────────────────────────────

fn ensure_platform_allows(op: NvmeOp) -> Result<()> {
    if platform::allows(op) {
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    let reason = super::windows_env::current().nvme_refusal(op).to_string();
    #[cfg(not(target_os = "windows"))]
    let reason = "NVMe firmware erase is not supported on this platform".to_string();
    Err(DriveWipeError::PlatformNotSupported(reason))
}

/// Run `op` against the drive through this platform's transport.
fn run_on_platform(drive: &DriveInfo, op: NvmeOp, on_progress: &mut dyn FnMut(f32)) -> Result<()> {
    ensure_platform_allows(op)?;
    platform::with_admin(drive, &mut |admin, nsid| {
        run_op(admin, nsid, op, on_progress)
    })
}

/// Ask the controller whether it can run `op`, without changing anything on
/// the drive (Identify Controller only).
pub(crate) fn probe_controller(drive: &DriveInfo, op: NvmeOp) -> Result<()> {
    ensure_platform_allows(op)?;
    platform::with_admin(drive, &mut |admin, _nsid| {
        check_capability(&controller_caps(admin)?, op)
    })
}

// ── Linux transport ─────────────────────────────────────────────────────────

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::os::unix::io::AsRawFd;

    /// `NVME_IOCTL_ADMIN_CMD` = `_IOWR('N', 0x41, struct nvme_admin_cmd)`.
    const NVME_IOCTL_ADMIN_CMD: u64 = 0xC048_4E41;

    /// `struct nvme_passthru_cmd` from `<linux/nvme_ioctl.h>`.
    #[repr(C)]
    #[derive(Default)]
    struct NvmePassthruCmd {
        opcode: u8,
        flags: u8,
        rsvd1: u16,
        nsid: u32,
        cdw2: u32,
        cdw3: u32,
        metadata: u64,
        addr: u64,
        metadata_len: u32,
        data_len: u32,
        cdw10: u32,
        cdw11: u32,
        cdw12: u32,
        cdw13: u32,
        cdw14: u32,
        cdw15: u32,
        timeout_ms: u32,
        result: u32,
    }

    const _: () = assert!(std::mem::size_of::<NvmePassthruCmd>() == 72);

    struct LinuxNvme {
        file: std::fs::File,
    }

    impl NvmeAdmin for LinuxNvme {
        fn admin(&mut self, cmd: &AdminCommand, data: Option<&mut [u8]>) -> std::io::Result<u32> {
            let (addr, data_len) = match data {
                Some(buf) => (buf.as_mut_ptr() as u64, buf.len() as u32),
                None => (0, 0),
            };
            let mut raw = NvmePassthruCmd {
                opcode: cmd.opcode,
                nsid: cmd.nsid,
                addr,
                data_len,
                cdw10: cmd.cdw10,
                cdw11: cmd.cdw11,
                timeout_ms: cmd.timeout_ms,
                ..Default::default()
            };
            // SAFETY: `raw` matches the kernel's nvme_passthru_cmd layout and
            // `addr` points at a live buffer of `data_len` bytes for the
            // duration of the call.
            let ret = unsafe {
                libc::ioctl(
                    self.file.as_raw_fd(),
                    NVME_IOCTL_ADMIN_CMD as _,
                    &mut raw as *mut NvmePassthruCmd,
                )
            };
            if ret < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                // A positive return is the NVMe status field of a command the
                // controller completed with an error.
                Ok(ret as u32)
            }
        }
    }

    /// `/dev/nvme0n1` → `/dev/nvme0`; `/dev/nvme0` is returned unchanged.
    pub(super) fn controller_device(path: &std::path::Path) -> String {
        let s = path.to_string_lossy();
        match s.rfind("nvme") {
            Some(idx) => {
                let after = &s[idx + 4..];
                let end = after
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(after.len());
                format!("/dev/nvme{}", &after[..end])
            }
            None => s.to_string(),
        }
    }

    pub(super) fn allows(_op: NvmeOp) -> bool {
        true
    }

    pub(super) fn with_admin(
        drive: &DriveInfo,
        f: &mut dyn FnMut(&mut dyn NvmeAdmin, u32) -> Result<()>,
    ) -> Result<()> {
        let char_dev = controller_device(&drive.path);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&char_dev)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    DriveWipeError::InsufficientPrivileges {
                        message: format!("Cannot open {char_dev} — run as root"),
                    }
                } else {
                    DriveWipeError::Io {
                        path: char_dev.clone().into(),
                        source: e,
                    }
                }
            })?;
        let nsid = namespace_id_from_path(&drive.path).unwrap_or(1);
        f(&mut LinuxNvme { file }, nsid)
    }
}

// ── Windows transport ───────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::ffi::OsStr;
    use std::mem;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        IOCTL_STORAGE_PROTOCOL_COMMAND, IOCTL_STORAGE_QUERY_PROPERTY, NVMeDataTypeIdentify,
        NVMeDataTypeLogPage, PropertyStandardQuery, ProtocolTypeNvme,
        STORAGE_PROTOCOL_COMMAND_FLAG_ADAPTER_REQUEST, STORAGE_PROTOCOL_DATA_DESCRIPTOR,
        STORAGE_PROTOCOL_SPECIFIC_DATA, STORAGE_PROTOCOL_STATUS_ERROR,
        STORAGE_PROTOCOL_STATUS_SUCCESS, STORAGE_PROTOCOL_STRUCTURE_VERSION,
        StorageAdapterProtocolSpecificProperty, StorageDeviceProtocolSpecificProperty,
    };
    use windows::core::PCWSTR;

    /// `STORAGE_PROTOCOL_COMMAND` header followed by the 64-byte NVMe command.
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProtocolCommand {
        Version: u32,
        Length: u32,
        ProtocolType: i32,
        Flags: u32,
        ReturnStatus: u32,
        ErrorCode: u32,
        CommandLength: u32,
        ErrorInfoLength: u32,
        DataToDeviceTransferLength: u32,
        DataFromDeviceTransferLength: u32,
        TimeOutValue: u32,
        ErrorInfoOffset: u32,
        DataToDeviceBufferOffset: u32,
        DataFromDeviceBufferOffset: u32,
        CommandSpecific: u32,
        Reserved0: u32,
        FixedProtocolReturnData: u32,
        Reserved1: [u32; 3],
        Command: [u32; 16],
    }

    /// `STORAGE_PROPERTY_QUERY` whose AdditionalParameters hold a
    /// `STORAGE_PROTOCOL_SPECIFIC_DATA`, followed by room for the returned data.
    #[repr(C)]
    struct ProtocolQuery {
        property_id: i32,
        query_type: i32,
        specific: STORAGE_PROTOCOL_SPECIFIC_DATA,
        data: [u8; IDENTIFY_LEN],
    }

    struct WindowsNvme {
        handle: HANDLE,
    }

    impl Drop for WindowsNvme {
        fn drop(&mut self) {
            // SAFETY: the handle was opened by CreateFileW and is closed once.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }

    impl WindowsNvme {
        fn query(&mut self, cmd: &AdminCommand, out: &mut [u8]) -> std::io::Result<u32> {
            let (property, data_type, request, sub) = match cmd.opcode {
                OPC_IDENTIFY => (
                    StorageAdapterProtocolSpecificProperty,
                    NVMeDataTypeIdentify.0 as u32,
                    cmd.cdw10 & 0xFF,
                    cmd.nsid,
                ),
                _ => (
                    StorageDeviceProtocolSpecificProperty,
                    NVMeDataTypeLogPage.0 as u32,
                    cmd.cdw10 & 0xFF,
                    0,
                ),
            };
            let len = out.len().min(IDENTIFY_LEN) as u32;

            // SAFETY: ProtocolQuery is plain old data; zero is a valid value
            // for every field.
            let mut q: ProtocolQuery = unsafe { mem::zeroed() };
            q.property_id = property.0;
            q.query_type = PropertyStandardQuery.0;
            q.specific.ProtocolType = ProtocolTypeNvme;
            q.specific.DataType = data_type;
            q.specific.ProtocolDataRequestValue = request;
            q.specific.ProtocolDataRequestSubValue = sub;
            q.specific.ProtocolDataOffset = mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() as u32;
            q.specific.ProtocolDataLength = len;

            let size = mem::size_of::<ProtocolQuery>() as u32;
            let mut returned = 0u32;
            // SAFETY: input and output both point at `q`, which is `size`
            // bytes long and lives for the duration of the call.
            unsafe {
                DeviceIoControl(
                    self.handle,
                    IOCTL_STORAGE_QUERY_PROPERTY,
                    Some(&q as *const _ as *const _),
                    size,
                    Some(&mut q as *mut _ as *mut _),
                    size,
                    Some(&mut returned),
                    None,
                )
            }
            .map_err(|e| std::io::Error::other(e.to_string()))?;

            // The output overlays a STORAGE_PROTOCOL_DATA_DESCRIPTOR: Version,
            // Size, then the protocol-specific data whose ProtocolDataOffset
            // is relative to itself.
            let desc = &q as *const ProtocolQuery as *const STORAGE_PROTOCOL_DATA_DESCRIPTOR;
            // SAFETY: the descriptor fits within `q` and is properly aligned.
            let desc = unsafe { &*desc };
            let specific = &desc.ProtocolSpecificData;
            let base = mem::offset_of!(STORAGE_PROTOCOL_DATA_DESCRIPTOR, ProtocolSpecificData);
            let start = base + specific.ProtocolDataOffset as usize;
            let avail = specific.ProtocolDataLength as usize;
            if specific.ProtocolDataOffset == 0 || start + avail > size as usize {
                return Err(std::io::Error::other(
                    "Malformed STORAGE_PROTOCOL_DATA_DESCRIPTOR from the storage driver",
                ));
            }
            // SAFETY: bounds were checked against the size of `q` above.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    (&q as *const ProtocolQuery as *const u8).add(start),
                    avail,
                )
            };
            let n = bytes.len().min(out.len());
            out[..n].copy_from_slice(&bytes[..n]);
            Ok(0)
        }

        fn command(&mut self, cmd: &AdminCommand) -> std::io::Result<u32> {
            // SAFETY: ProtocolCommand is plain old data.
            let mut pc: ProtocolCommand = unsafe { mem::zeroed() };
            pc.Version = STORAGE_PROTOCOL_STRUCTURE_VERSION;
            pc.Length = mem::offset_of!(ProtocolCommand, Command) as u32;
            pc.ProtocolType = ProtocolTypeNvme.0;
            pc.Flags = STORAGE_PROTOCOL_COMMAND_FLAG_ADAPTER_REQUEST;
            pc.CommandLength = 64;
            pc.TimeOutValue = (cmd.timeout_ms / 1000).max(1);
            pc.Command[0] = cmd.opcode as u32;
            pc.Command[1] = cmd.nsid;
            pc.Command[10] = cmd.cdw10;
            pc.Command[11] = cmd.cdw11;

            let size = mem::size_of::<ProtocolCommand>() as u32;
            let mut returned = 0u32;
            // SAFETY: input and output both point at `pc`, `size` bytes long.
            unsafe {
                DeviceIoControl(
                    self.handle,
                    IOCTL_STORAGE_PROTOCOL_COMMAND,
                    Some(&pc as *const _ as *const _),
                    size,
                    Some(&mut pc as *mut _ as *mut _),
                    size,
                    Some(&mut returned),
                    None,
                )
            }
            .map_err(|e| std::io::Error::other(e.to_string()))?;

            match pc.ReturnStatus {
                STORAGE_PROTOCOL_STATUS_SUCCESS => Ok(0),
                // The controller completed the command with an error; for NVMe
                // ErrorCode carries the completion status field.
                STORAGE_PROTOCOL_STATUS_ERROR => Ok(if pc.ErrorCode == 0 {
                    0x06 // Internal Error: failed, but no status was reported.
                } else {
                    pc.ErrorCode
                }),
                other => Err(std::io::Error::other(format!(
                    "Storage driver did not run the NVMe command (STORAGE_PROTOCOL_STATUS {other})"
                ))),
            }
        }
    }

    impl NvmeAdmin for WindowsNvme {
        fn admin(&mut self, cmd: &AdminCommand, data: Option<&mut [u8]>) -> std::io::Result<u32> {
            match (cmd.opcode, data) {
                (OPC_IDENTIFY | OPC_GET_LOG_PAGE, Some(out)) => self.query(cmd, out),
                (_, None) => self.command(cmd),
                (op, Some(_)) => Err(std::io::Error::other(format!(
                    "NVMe admin opcode {op:#04x} with a data transfer is not supported on Windows"
                ))),
            }
        }
    }

    /// Microsoft's NVMe driver only passes Format and Sanitize through in
    /// some environments; see [`super::super::windows_env`].
    pub(super) fn allows(op: NvmeOp) -> bool {
        super::super::windows_env::current().allows_nvme(op)
    }

    pub(super) fn with_admin(
        drive: &DriveInfo,
        f: &mut dyn FnMut(&mut dyn NvmeAdmin, u32) -> Result<()>,
    ) -> Result<()> {
        let path_str = drive.path.to_string_lossy().to_string();
        let wide: Vec<u16> = OsStr::new(&path_str)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 path.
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
            reason: format!("Failed to open {path_str}: {e}"),
        })?;
        // Windows addresses the namespace behind the PhysicalDrive handle.
        f(&mut WindowsNvme { handle }, 1)
    }
}

// ── macOS transport ─────────────────────────────────────────────────────────

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    fn find_nvme_cli() -> Option<&'static str> {
        ["/opt/homebrew/bin/nvme", "/usr/local/bin/nvme"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
    }

    /// macOS has no public NVMe admin passthrough, so admin commands go
    /// through `nvme admin-passthru`. Every command, including the Identify
    /// and log reads, flows through the same engine as on Linux and Windows,
    /// so capability checks and status decoding are identical.
    struct NvmeCli {
        nvme: &'static str,
        dev: String,
    }

    impl NvmeAdmin for NvmeCli {
        fn admin(&mut self, cmd: &AdminCommand, data: Option<&mut [u8]>) -> std::io::Result<u32> {
            let mut args = vec![
                "admin-passthru".to_string(),
                self.dev.clone(),
                format!("--opcode={}", cmd.opcode),
                format!("--namespace-id={}", cmd.nsid),
                format!("--cdw10={}", cmd.cdw10),
                format!("--cdw11={}", cmd.cdw11),
                format!("--timeout={}", cmd.timeout_ms),
            ];
            if let Some(buf) = &data {
                args.push(format!("--data-len={}", buf.len()));
                args.push("--read".into());
                args.push("--raw-binary".into());
            }
            let out = std::process::Command::new(self.nvme).args(&args).output()?;
            if !out.status.success() {
                // nvme-cli reports a controller error as "NVMe status: ...(0x..)".
                return Ok(
                    parse_cli_status(&String::from_utf8_lossy(&out.stderr)).unwrap_or(0x0006)
                );
            }
            if let Some(buf) = data {
                if out.stdout.len() < buf.len() {
                    return Err(std::io::Error::other(format!(
                        "nvme admin-passthru returned {} of {} bytes",
                        out.stdout.len(),
                        buf.len()
                    )));
                }
                buf.copy_from_slice(&out.stdout[..buf.len()]);
            }
            Ok(0)
        }
    }

    /// Offered whenever the drive is NVMe; a missing nvme-cli is reported
    /// when the erase starts, with how to install it.
    pub(super) fn allows(_op: NvmeOp) -> bool {
        true
    }

    pub(super) fn with_admin(
        drive: &DriveInfo,
        f: &mut dyn FnMut(&mut dyn NvmeAdmin, u32) -> Result<()>,
    ) -> Result<()> {
        let nvme = find_nvme_cli().ok_or_else(|| {
            DriveWipeError::PlatformNotSupported(
                "NVMe firmware erase on macOS needs nvme-cli (brew install nvme-cli), or boot \
                 the DriveWipe live image"
                    .into(),
            )
        })?;
        let mut cli = NvmeCli {
            nvme,
            dev: drive.path.to_string_lossy().to_string(),
        };
        f(&mut cli, 1)
    }
}

/// Extract the status code nvme-cli prints for a failed command, e.g.
/// `NVMe status: INVALID_FIELD: ... (0x4002)`.
#[cfg(any(target_os = "macos", test))]
fn parse_cli_status(stderr: &str) -> Option<u32> {
    let line = stderr.lines().find(|l| l.contains("NVMe status"))?;
    let start = line.rfind("(0x")? + 3;
    let end = start + line[start..].find(')')?;
    u32::from_str_radix(&line[start..end], 16)
        .ok()
        .map(|v| v & 0x3FFF)
        .filter(|&v| v != 0)
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod platform {
    use super::*;
    pub(super) fn allows(_: NvmeOp) -> bool {
        false
    }

    pub(super) fn with_admin(
        _: &DriveInfo,
        _: &mut dyn FnMut(&mut dyn NvmeAdmin, u32) -> Result<()>,
    ) -> Result<()> {
        Err(DriveWipeError::PlatformNotSupported(
            "NVMe firmware erase is not supported on this platform".into(),
        ))
    }
}

// ── Tests against a simulated controller ────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A scriptable NVMe controller.
    struct FakeController {
        caps: [u8; IDENTIFY_LEN],
        namespace: [u8; IDENTIFY_LEN],
        /// Status returned for Format / Sanitize.
        command_status: u32,
        /// Successive Sanitize Status logs; the last one repeats.
        logs: VecDeque<std::result::Result<[u8; 20], ()>>,
        issued: Vec<AdminCommand>,
    }

    impl FakeController {
        fn new() -> Self {
            Self {
                caps: [0; IDENTIFY_LEN],
                namespace: [0; IDENTIFY_LEN],
                command_status: 0,
                logs: VecDeque::new(),
                issued: Vec::new(),
            }
        }

        fn with_format(mut self, crypto: bool) -> Self {
            self.caps[256] |= 1 << 1;
            if crypto {
                self.caps[524] |= 1 << 2;
            }
            self
        }

        fn with_sanicap(mut self, sanicap: u32) -> Self {
            self.caps[328..332].copy_from_slice(&sanicap.to_le_bytes());
            self
        }

        fn log(mut self, sstat: u16, sprog: u16, scdw10: u32) -> Self {
            let mut l = [0u8; 20];
            l[0..2].copy_from_slice(&sprog.to_le_bytes());
            l[2..4].copy_from_slice(&sstat.to_le_bytes());
            l[4..8].copy_from_slice(&scdw10.to_le_bytes());
            l[8..20].copy_from_slice(&[0xFF; 12]);
            self.logs.push_back(Ok(l));
            self
        }

        fn unreadable_log(mut self) -> Self {
            self.logs.push_back(Err(()));
            self
        }

        fn commands(&self, opcode: u8) -> Vec<AdminCommand> {
            self.issued
                .iter()
                .copied()
                .filter(|c| c.opcode == opcode)
                .collect()
        }
    }

    impl NvmeAdmin for FakeController {
        fn admin(&mut self, cmd: &AdminCommand, data: Option<&mut [u8]>) -> std::io::Result<u32> {
            self.issued.push(*cmd);
            match cmd.opcode {
                OPC_IDENTIFY => {
                    let src = if cmd.cdw10 == CNS_CONTROLLER {
                        &self.caps
                    } else {
                        &self.namespace
                    };
                    data.unwrap().copy_from_slice(src);
                    Ok(0)
                }
                OPC_GET_LOG_PAGE => {
                    let entry = if self.logs.len() > 1 {
                        self.logs.pop_front().unwrap()
                    } else {
                        *self.logs.front().expect("no log scripted")
                    };
                    match entry {
                        Ok(l) => {
                            data.unwrap()[..20].copy_from_slice(&l);
                            Ok(0)
                        }
                        Err(()) => Err(std::io::Error::other("log read failed")),
                    }
                }
                _ => Ok(self.command_status),
            }
        }
    }

    fn sanitize(ctrl: &mut FakeController, sanact: u32) -> Result<()> {
        run_sanitize(ctrl, sanact, 0, &mut |_| {}, &mut |_| {})
    }

    #[test]
    fn rejected_format_is_an_error_not_a_success() {
        // Invalid Field in Command, the classic "SES=2 not supported" reply.
        let mut ctrl = FakeController::new().with_format(true);
        ctrl.command_status = 0x4002;
        let err = run_format(&mut ctrl, 1, SES_CRYPTO).unwrap_err();
        assert!(err.to_string().contains("rejected"), "{err}");
    }

    #[test]
    fn crypto_format_refused_when_controller_lacks_it() {
        let mut ctrl = FakeController::new().with_format(false);
        assert!(run_format(&mut ctrl, 1, SES_CRYPTO).is_err());
        assert!(
            ctrl.commands(OPC_FORMAT_NVM).is_empty(),
            "must not attempt the format"
        );
    }

    #[test]
    fn format_keeps_the_current_lba_format() {
        let mut ctrl = FakeController::new().with_format(false);
        // FLBAS = format 1 with metadata at end of LBA; DPS = PI type 1.
        ctrl.namespace[26] = 0x11;
        ctrl.namespace[29] = 0x01;
        run_format(&mut ctrl, 3, SES_USER_DATA).unwrap();
        let f = ctrl.commands(OPC_FORMAT_NVM);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].nsid, 3);
        assert_eq!(f[0].cdw10 & 0xF, 1, "LBAF must stay 1, not reset to 0");
        assert_eq!((f[0].cdw10 >> 4) & 1, 1, "MSET preserved");
        assert_eq!((f[0].cdw10 >> 5) & 7, 1, "PI preserved");
        assert_eq!((f[0].cdw10 >> 9) & 7, SES_USER_DATA);
    }

    #[test]
    fn extended_lba_format_index_round_trips() {
        let mut id = [0u8; IDENTIFY_LEN];
        id[26] = 0x03 | (0x1 << 5); // index 0x13
        let f = NamespaceFormat::parse(&id);
        assert_eq!(f.lbaf, 0x13);
        let cdw10 = f.format_cdw10(0);
        assert_eq!(cdw10 & 0xF, 0x3);
        assert_eq!((cdw10 >> 12) & 0x3, 0x1);
    }

    #[test]
    fn unsupported_sanitize_is_refused_before_issuing() {
        let mut ctrl = FakeController::new().with_sanicap(0b001); // crypto only
        assert!(sanitize(&mut ctrl, SANACT_BLOCK_ERASE).is_err());
        assert!(ctrl.commands(OPC_SANITIZE).is_empty());
    }

    #[test]
    fn rejected_sanitize_is_an_error() {
        let mut ctrl = FakeController::new().with_sanicap(0b111).log(0, 0, 0);
        ctrl.command_status = 0x0001; // Invalid Command Opcode
        assert!(sanitize(&mut ctrl, SANACT_BLOCK_ERASE).is_err());
    }

    #[test]
    fn sanitize_waits_for_completion() {
        let mut ctrl = FakeController::new()
            .with_sanicap(0b111)
            .log(2, 0x4000, SANACT_BLOCK_ERASE)
            .log(2, 0xC000, SANACT_BLOCK_ERASE)
            .log(1, 0xFFFF, SANACT_BLOCK_ERASE);
        let mut seen = Vec::new();
        run_sanitize(&mut ctrl, SANACT_BLOCK_ERASE, 0, &mut |_| {}, &mut |p| {
            seen.push(p)
        })
        .unwrap();
        assert!(
            seen.len() >= 2 && seen[0] < seen[1],
            "progress reported: {seen:?}"
        );
        assert_eq!(ctrl.commands(OPC_SANITIZE)[0].nsid, 0);
    }

    #[test]
    fn completed_without_deallocation_counts_as_success() {
        // SSTAT 4 previously fell through and polled forever.
        let mut ctrl =
            FakeController::new()
                .with_sanicap(0b111)
                .log(4, 0xFFFF, SANACT_CRYPTO_ERASE);
        sanitize(&mut ctrl, SANACT_CRYPTO_ERASE).unwrap();
    }

    #[test]
    fn reported_failure_is_an_error() {
        let mut ctrl = FakeController::new()
            .with_sanicap(0b111)
            .log(2, 0x1000, SANACT_BLOCK_ERASE)
            .log(3, 0x1000, SANACT_BLOCK_ERASE);
        assert!(sanitize(&mut ctrl, SANACT_BLOCK_ERASE).is_err());
    }

    #[test]
    fn unreadable_log_is_not_assumed_complete() {
        let mut ctrl = FakeController::new().with_sanicap(0b111).unreadable_log();
        assert!(sanitize(&mut ctrl, SANACT_BLOCK_ERASE).is_err());
    }

    #[test]
    fn log_that_never_shows_the_sanitize_is_an_error() {
        let mut ctrl = FakeController::new().with_sanicap(0b111).log(0, 0, 0);
        assert!(sanitize(&mut ctrl, SANACT_BLOCK_ERASE).is_err());
    }

    #[test]
    fn completion_of_a_different_sanitize_is_rejected() {
        let mut ctrl =
            FakeController::new()
                .with_sanicap(0b111)
                .log(1, 0xFFFF, SANACT_CRYPTO_ERASE);
        assert!(sanitize(&mut ctrl, SANACT_BLOCK_ERASE).is_err());
    }

    #[test]
    fn overwrite_requests_exactly_one_pass() {
        assert_eq!(
            sanitize_cdw10(SANACT_OVERWRITE),
            SANACT_OVERWRITE | (1 << 4)
        );
        assert_eq!(sanitize_cdw10(SANACT_BLOCK_ERASE), SANACT_BLOCK_ERASE);
    }

    #[test]
    fn status_decoding_names_the_problem() {
        assert!(check_status("x", 0).is_ok());
        let e = check_status("Sanitize", 0x0001).unwrap_err().to_string();
        assert!(e.contains("does not implement"), "{e}");
        // The DNR bit must not hide the code.
        let e = check_status("Format", 0x4002).unwrap_err().to_string();
        assert!(e.contains("invalid field"), "{e}");
    }

    #[test]
    fn namespace_ids_are_parsed_from_paths() {
        use std::path::Path;
        assert_eq!(namespace_id_from_path(Path::new("/dev/nvme0n1")), Some(1));
        assert_eq!(namespace_id_from_path(Path::new("/dev/nvme12n3")), Some(3));
        assert_eq!(namespace_id_from_path(Path::new("/dev/nvme0n1p2")), Some(1));
        assert_eq!(namespace_id_from_path(Path::new("/dev/nvme0")), None);
    }

    #[test]
    fn nvme_cli_status_is_parsed_from_stderr() {
        let stderr = "NVMe status: INVALID_OPCODE: The associated command opcode field is not \
                      valid(0x4001)";
        assert_eq!(parse_cli_status(stderr), Some(0x0001));
        let stderr = "admin-passthru: something\nNVMe status: SANITIZE_IN_PROGRESS: A sanitize \
                      operation is in progress(0x101d)\n";
        assert_eq!(parse_cli_status(stderr), Some(0x101D));
        // A transport failure has no status; the caller falls back to a
        // generic internal error rather than treating it as success.
        assert_eq!(parse_cli_status("open: Permission denied"), None);
        assert_eq!(parse_cli_status("NVMe status: SUCCESS(0x0)"), None);
    }
}
