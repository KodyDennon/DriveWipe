//! TCG Opal crypto erase — makes the drive discard its media encryption keys,
//! rendering all user data unrecoverable.
//!
//! - **Linux:** the kernel's `sed-opal` ioctls (`linux/sed-opal.h`)
//! - **macOS / Windows:** not supported (no kernel SED interface)
//!
//! Sequence on a factory-fresh drive:
//! 1. `IOC_OPAL_TAKE_OWNERSHIP` — the kernel authenticates with the drive's
//!    own MSID and sets the SID password to DriveWipe's temporary password.
//! 2. `IOC_OPAL_ACTIVATE_LSP` — activate the Locking SP, so that reverting the
//!    Admin SP also reverts the Locking SP (and with it every media key).
//! 3. `IOC_OPAL_REVERT_TPR` — revert the TPer to factory state.
//!
//! If a previous run was interrupted after step 1, the SID password is
//! DriveWipe's temporary password; the sequence detects that and finishes the
//! revert instead of failing. A drive owned by anyone else needs a PSID revert
//! ([`psid_revert`]) with the PSID printed on the drive label.
//!
//! The sed-opal ioctls return **positive** TCG method status codes when the
//! drive refuses a method; only zero is success.

use async_trait::async_trait;
use crossbeam_channel::Sender;

use crate::error::{DriveWipeError, Result};
use crate::progress::ProgressEvent;
use crate::types::DriveInfo;

use super::firmware::FirmwareWipe;

/// SID password DriveWipe sets between taking ownership and reverting.
///
/// Fixed and published so an interrupted erase can always be finished, by
/// DriveWipe itself or with `sedutil-cli -n --revertTPer DriveWipeTmpPwd <dev>`
/// (`-n` because sed-opal sends the password unhashed).
pub const OPAL_TEMP_PASSWORD: &str = "DriveWipeTmpPwd";

/// Linux errno for "no such device"; sed-opal returns it from ACTIVATE_LSP
/// when the Locking SP is not in the Manufactured-Inactive state.
#[cfg(any(target_os = "linux", test))]
const ENODEV: i32 = 19;

#[cfg(any(target_os = "linux", test))]
/// Why an Opal operation did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OpalFailure {
    /// The drive refused the method with a TCG status code.
    Status(u32),
    /// The kernel rejected the request (negated errno).
    Errno(i32),
}

#[cfg(any(target_os = "linux", test))]
const TCG_NOT_AUTHORIZED: u32 = 0x01;

#[cfg(any(target_os = "linux", test))]
fn tcg_status_name(code: u32) -> &'static str {
    match code {
        0x01 => "NOT_AUTHORIZED",
        0x03 => "SP_BUSY",
        0x04 => "SP_FAILED",
        0x05 => "SP_DISABLED",
        0x06 => "SP_FROZEN",
        0x07 => "NO_SESSIONS_AVAILABLE",
        0x08 => "UNIQUENESS_CONFLICT",
        0x09 => "INSUFFICIENT_SPACE",
        0x0A => "INSUFFICIENT_ROWS",
        0x0C => "INVALID_PARAMETER",
        0x0F => "TPER_MALFUNCTION",
        0x10 => "TRANSACTION_FAILURE",
        0x11 => "RESPONSE_OVERFLOW",
        0x12 => "AUTHORITY_LOCKED_OUT",
        0x3F => "FAIL",
        _ => "unknown status",
    }
}

#[cfg(any(target_os = "linux", test))]
impl std::fmt::Display for OpalFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status(c) => write!(
                f,
                "drive returned TCG status {c:#04x} ({})",
                tcg_status_name(*c)
            ),
            Self::Errno(e) => write!(f, "{}", std::io::Error::from_raw_os_error(*e)),
        }
    }
}

#[cfg(any(target_os = "linux", test))]
/// The three sed-opal operations the erase needs.
pub(crate) trait OpalOps {
    fn take_ownership(&mut self, new_sid: &[u8]) -> std::result::Result<(), OpalFailure>;
    fn activate_lsp(&mut self, sid: &[u8]) -> std::result::Result<(), OpalFailure>;
    fn revert_tper(&mut self, sid: &[u8]) -> std::result::Result<(), OpalFailure>;
}

#[cfg(any(target_os = "linux", test))]
fn psid_hint() -> &'static str {
    "The drive's SID is owned by someone else. A PSID revert (using the PSID \
     printed on the drive label) erases it without the owner's password."
}

#[cfg(any(target_os = "linux", test))]
fn opal_err(step: &str, e: OpalFailure) -> DriveWipeError {
    let mut reason = format!("{step} failed: {e}");
    if e == OpalFailure::Status(TCG_NOT_AUTHORIZED) {
        reason.push_str(". ");
        reason.push_str(psid_hint());
    }
    DriveWipeError::FirmwareError { reason }
}

#[cfg(any(target_os = "linux", test))]
/// Run the crypto-erase sequence against any [`OpalOps`] implementation.
pub(crate) fn run_opal_erase(
    ops: &mut dyn OpalOps,
    on_progress: &mut dyn FnMut(f32),
) -> Result<()> {
    let pwd = OPAL_TEMP_PASSWORD.as_bytes();
    on_progress(0.0);

    match ops.take_ownership(pwd) {
        Ok(()) => {}
        // Already owned: continue only if the SID is DriveWipe's own temporary
        // password from an interrupted run (ACTIVATE then proves it).
        Err(OpalFailure::Status(TCG_NOT_AUTHORIZED)) => {}
        Err(e) => return Err(opal_err("Taking ownership (IOC_OPAL_TAKE_OWNERSHIP)", e)),
    }
    on_progress(30.0);

    match ops.activate_lsp(pwd) {
        Ok(()) => {}
        // The Locking SP is already active; reverting still erases it.
        Err(OpalFailure::Errno(e)) if e == ENODEV => {}
        Err(e) => {
            return Err(opal_err(
                "Activating the Locking SP (IOC_OPAL_ACTIVATE_LSP)",
                e,
            ));
        }
    }
    on_progress(60.0);

    ops.revert_tper(pwd)
        .map_err(|e| opal_err("Reverting the TPer (IOC_OPAL_REVERT_TPR)", e))?;

    on_progress(100.0);
    Ok(())
}

// ── Level 0 Discovery ────────────────────────────────────────────────────────

/// What TCG Level 0 Discovery says about a drive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpalDiscovery {
    /// An Opal (1.0 or 2.x) SSC feature descriptor is present.
    pub opal: bool,
    /// The Locking feature reports media encryption.
    pub media_encryption: bool,
    /// The Locking SP has been activated (someone has used the drive's locking).
    pub locking_enabled: bool,
    /// A locking range is currently locked.
    pub locked: bool,
}

impl OpalDiscovery {
    /// Whether DriveWipe can crypto-erase this drive with the Opal sequence.
    pub fn is_opal_sed(&self) -> bool {
        self.opal && self.media_encryption
    }

    /// Parse a Level 0 Discovery response (TCG Storage Architecture Core
    /// Spec §3.3.6): a 48-byte header, then feature descriptors of
    /// code (u16 BE), version, length, data.
    pub fn parse(buf: &[u8]) -> Option<Self> {
        if buf.len() < 48 {
            return None;
        }
        let param_len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let end = (param_len + 4).min(buf.len());
        let mut out = Self::default();
        let mut i = 48;
        while i + 4 <= end {
            let code = u16::from_be_bytes([buf[i], buf[i + 1]]);
            let len = usize::from(buf[i + 3]);
            let data = &buf[i + 4..(i + 4 + len).min(end)];
            match code {
                0x0002 => {
                    if let Some(&flags) = data.first() {
                        out.locking_enabled = flags & 0x02 != 0;
                        out.locked = flags & 0x04 != 0;
                        out.media_encryption = flags & 0x08 != 0;
                    }
                }
                0x0200 | 0x0203 => out.opal = true,
                _ => {}
            }
            i += 4 + len;
        }
        Some(out)
    }
}

/// Ask the drive for its Level 0 Discovery, if the platform can.
pub fn discover(drive_path: &std::path::Path) -> Option<OpalDiscovery> {
    #[cfg(target_os = "linux")]
    {
        linux::discovery(drive_path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = drive_path;
        None
    }
}

/// The PSID with surrounding whitespace removed, or an error if it cannot be
/// one: a PSID is 32 alphanumeric characters.
pub fn check_psid(psid: &str) -> Result<&str> {
    let psid = psid.trim();
    if psid.len() != 32 || !psid.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(DriveWipeError::FirmwareError {
            reason: "a PSID is the 32-character code printed on the drive label".into(),
        });
    }
    Ok(psid)
}

/// Whether this platform can send a PSID revert.
pub fn psid_revert_supported() -> Result<()> {
    if cfg!(target_os = "linux") {
        Ok(())
    } else {
        Err(DriveWipeError::PlatformNotSupported(
            "PSID revert needs the Linux sed-opal driver (use the DriveWipe live image)".into(),
        ))
    }
}

/// Factory-reset a drive with the PSID from its label. Erases all data
/// regardless of who owns the drive.
pub fn psid_revert(drive_path: &std::path::Path, psid: &str) -> Result<()> {
    let psid = check_psid(psid)?;
    #[cfg(target_os = "linux")]
    {
        let dev = linux::SedOpal::open(drive_path)?;
        dev.psid_revert(psid.as_bytes())
            .map_err(|e| opal_err("PSID revert (IOC_OPAL_PSID_REVERT_TPR)", e))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (drive_path, psid);
        psid_revert_supported()
    }
}

// ── Method type ──────────────────────────────────────────────────────────────

/// TCG Opal crypto erase — destroys the encryption key on a self-encrypting drive (SED).
pub struct TcgOpalCryptoErase;

#[async_trait]
impl FirmwareWipe for TcgOpalCryptoErase {
    fn id(&self) -> &str {
        "tcg-opal"
    }

    fn name(&self) -> &str {
        "TCG Opal Crypto Erase"
    }

    fn description(&self) -> &str {
        "Destroys the encryption key on a self-encrypting drive (SED), rendering all data \
         unrecoverable. Near-instant operation. Requires TCG Opal support."
    }

    /// The Opal transport exists only on Linux (the kernel's sed-opal
    /// interface); elsewhere the drive is erased from the live image.
    fn is_supported(&self, drive: &DriveInfo) -> bool {
        drive.is_sed && cfg!(target_os = "linux")
    }

    fn unsupported_reason(&self, drive: &DriveInfo) -> String {
        if !cfg!(target_os = "linux") {
            "TCG Opal erase is available on Linux only for now; boot the DriveWipe live image"
                .to_string()
        } else {
            format!(
                "{} is not a TCG Opal self-encrypting drive (no Opal Locking feature with \
                 media encryption in its Level 0 Discovery)",
                drive.path.display()
            )
        }
    }

    /// Re-read Level 0 Discovery from the drive now, rather than trusting
    /// the enumeration-time flag.
    fn probe(&self, drive: &DriveInfo) -> Result<()> {
        match discover(&drive.path) {
            Some(d) if d.is_opal_sed() => Ok(()),
            Some(_) => Err(DriveWipeError::FirmwareNotSupported {
                reason: format!(
                    "{} answered Level 0 Discovery but is not an Opal drive with media encryption",
                    drive.path.display()
                ),
            }),
            None => Err(DriveWipeError::FirmwareNotSupported {
                reason: format!(
                    "{} did not answer TCG Level 0 Discovery (not a self-encrypting drive, or the kernel lacks sed-opal)",
                    drive.path.display()
                ),
            }),
        }
    }

    async fn execute(
        &self,
        drive: &DriveInfo,
        session_id: uuid::Uuid,
        progress_tx: &Sender<ProgressEvent>,
    ) -> Result<()> {
        let drive = drive.clone();
        let progress_tx = progress_tx.clone();
        tokio::task::spawn_blocking(move || {
            let _ = progress_tx.send(ProgressEvent::FirmwareEraseStarted {
                session_id,
                method_name: "TCG Opal Crypto Erase".to_string(),
            });
            let mut report = |percent: f32| {
                let _ = progress_tx.send(ProgressEvent::FirmwareEraseProgress {
                    session_id,
                    percent,
                });
            };

            #[cfg(target_os = "linux")]
            {
                let mut dev = linux::SedOpal::open(&drive.path)?;
                run_opal_erase(&mut dev, &mut report)
            }

            #[cfg(not(target_os = "linux"))]
            {
                let _ = (&drive, &mut report);
                Err(DriveWipeError::PlatformNotSupported(
                    "TCG Opal crypto erase needs the Linux sed-opal driver \
                     (use the DriveWipe live image)"
                        .into(),
                ))
            }
        })
        .await
        .map_err(|e| DriveWipeError::IoGeneric(std::io::Error::other(e.to_string())))?
    }
}

// ── Linux implementation ─────────────────────────────────────────────────────

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::os::unix::io::AsRawFd;

    const OPAL_KEY_MAX: usize = 256;
    const OPAL_MAX_LRS: usize = 9;

    /// `struct opal_key` from `include/uapi/linux/sed-opal.h`.
    #[repr(C)]
    pub(super) struct OpalKey {
        lr: u8,
        key_len: u8,
        key_type: u8, // OPAL_INCLUDED = 0
        align: [u8; 5],
        key: [u8; OPAL_KEY_MAX],
    }

    /// `struct opal_lr_act`.
    #[repr(C)]
    struct OpalLrAct {
        key: OpalKey,
        sum: u32,
        num_lrs: u8,
        lr: [u8; OPAL_MAX_LRS],
        align: [u8; 2],
    }

    /// `struct opal_discovery`.
    #[repr(C)]
    struct OpalDiscoveryReq {
        data: u64,
        size: u64,
    }

    const _: () = assert!(std::mem::size_of::<OpalKey>() == 264);
    const _: () = assert!(std::mem::size_of::<OpalLrAct>() == 280);
    const _: () = assert!(std::mem::size_of::<OpalDiscoveryReq>() == 16);

    /// `_IOW('p', nr, size)`
    const fn iow(nr: u32, size: usize) -> u32 {
        (1 << 30) | ((size as u32) << 16) | ((b'p' as u32) << 8) | nr
    }

    pub(super) const IOC_OPAL_TAKE_OWNERSHIP: u32 = iow(222, std::mem::size_of::<OpalKey>());
    pub(super) const IOC_OPAL_ACTIVATE_LSP: u32 = iow(223, std::mem::size_of::<OpalLrAct>());
    pub(super) const IOC_OPAL_REVERT_TPR: u32 = iow(226, std::mem::size_of::<OpalKey>());
    pub(super) const IOC_OPAL_PSID_REVERT_TPR: u32 = iow(232, std::mem::size_of::<OpalKey>());
    pub(super) const IOC_OPAL_DISCOVERY: u32 = iow(239, std::mem::size_of::<OpalDiscoveryReq>());

    // Values computed by the kernel's _IOW macro for these structs.
    const _: () = assert!(IOC_OPAL_TAKE_OWNERSHIP == 0x4108_70DE);
    const _: () = assert!(IOC_OPAL_ACTIVATE_LSP == 0x4118_70DF);
    const _: () = assert!(IOC_OPAL_REVERT_TPR == 0x4108_70E2);
    const _: () = assert!(IOC_OPAL_PSID_REVERT_TPR == 0x4108_70E8);
    const _: () = assert!(IOC_OPAL_DISCOVERY == 0x4010_70EF);

    impl OpalKey {
        pub(super) fn new(password: &[u8]) -> Self {
            let mut key = Self {
                lr: 0,
                key_len: password.len().min(OPAL_KEY_MAX) as u8,
                key_type: 0,
                align: [0; 5],
                key: [0; OPAL_KEY_MAX],
            };
            let len = usize::from(key.key_len);
            key.key[..len].copy_from_slice(&password[..len]);
            key
        }
    }

    pub(super) struct SedOpal {
        file: std::fs::File,
    }

    impl SedOpal {
        pub(super) fn open(path: &std::path::Path) -> Result<Self> {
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
            Ok(Self { file })
        }

        fn ioctl<T>(&self, request: u32, arg: &T) -> std::result::Result<(), OpalFailure> {
            // SAFETY: arg is a live, correctly sized #[repr(C)] struct matching
            // the request's encoded size (checked by the const asserts above).
            let ret = unsafe { libc::ioctl(self.file.as_raw_fd(), request as _, arg as *const T) };
            match ret {
                0 => Ok(()),
                r if r > 0 => Err(OpalFailure::Status(r as u32)),
                _ => Err(OpalFailure::Errno(
                    std::io::Error::last_os_error().raw_os_error().unwrap_or(0),
                )),
            }
        }

        pub(super) fn psid_revert(&self, psid: &[u8]) -> std::result::Result<(), OpalFailure> {
            self.ioctl(IOC_OPAL_PSID_REVERT_TPR, &OpalKey::new(psid))
        }
    }

    impl OpalOps for SedOpal {
        fn take_ownership(&mut self, new_sid: &[u8]) -> std::result::Result<(), OpalFailure> {
            self.ioctl(IOC_OPAL_TAKE_OWNERSHIP, &OpalKey::new(new_sid))
        }

        fn activate_lsp(&mut self, sid: &[u8]) -> std::result::Result<(), OpalFailure> {
            let act = OpalLrAct {
                key: OpalKey::new(sid),
                sum: 0,
                num_lrs: 1,
                lr: [0; OPAL_MAX_LRS], // global locking range
                align: [0; 2],
            };
            self.ioctl(IOC_OPAL_ACTIVATE_LSP, &act)
        }

        fn revert_tper(&mut self, sid: &[u8]) -> std::result::Result<(), OpalFailure> {
            self.ioctl(IOC_OPAL_REVERT_TPR, &OpalKey::new(sid))
        }
    }

    /// Level 0 Discovery through `IOC_OPAL_DISCOVERY` (Linux 6.4+). Older
    /// kernels answer ENOTTY and the drive is reported as not an Opal SED.
    pub(super) fn discovery(path: &std::path::Path) -> Option<OpalDiscovery> {
        let file = std::fs::File::open(path).ok()?;
        let mut buf = vec![0u8; 2048];
        let req = OpalDiscoveryReq {
            data: buf.as_mut_ptr() as u64,
            size: buf.len() as u64,
        };
        // SAFETY: req points at a live buffer of the stated size.
        let ret = unsafe { libc::ioctl(file.as_raw_fd(), IOC_OPAL_DISCOVERY as _, &req) };
        if ret < 0 {
            return None;
        }
        OpalDiscovery::parse(&buf)
    }
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// A drive following the Opal SID / Locking SP lifecycle.
    #[derive(Default)]
    struct FakeSed {
        /// None = factory state (SID == MSID).
        sid: Option<Vec<u8>>,
        lsp_active: bool,
        erased: bool,
        revert_status: Option<u32>,
        activate_failure: Option<OpalFailure>,
        log: Vec<&'static str>,
    }

    impl OpalOps for FakeSed {
        fn take_ownership(&mut self, new_sid: &[u8]) -> std::result::Result<(), OpalFailure> {
            self.log.push("take");
            if self.sid.is_some() {
                return Err(OpalFailure::Status(TCG_NOT_AUTHORIZED));
            }
            self.sid = Some(new_sid.to_vec());
            Ok(())
        }

        fn activate_lsp(&mut self, sid: &[u8]) -> std::result::Result<(), OpalFailure> {
            self.log.push("activate");
            if let Some(f) = self.activate_failure.clone() {
                return Err(f);
            }
            if self.sid.as_deref() != Some(sid) {
                return Err(OpalFailure::Status(TCG_NOT_AUTHORIZED));
            }
            if self.lsp_active {
                return Err(OpalFailure::Errno(ENODEV));
            }
            self.lsp_active = true;
            Ok(())
        }

        fn revert_tper(&mut self, sid: &[u8]) -> std::result::Result<(), OpalFailure> {
            self.log.push("revert");
            if let Some(s) = self.revert_status {
                return Err(OpalFailure::Status(s));
            }
            if self.sid.as_deref() != Some(sid) {
                return Err(OpalFailure::Status(TCG_NOT_AUTHORIZED));
            }
            self.erased = self.lsp_active;
            self.sid = None;
            self.lsp_active = false;
            Ok(())
        }
    }

    fn erase(d: &mut FakeSed) -> Result<()> {
        run_opal_erase(d, &mut |_| {})
    }

    #[test]
    fn fresh_drive_is_erased_and_returned_to_factory_state() {
        let mut d = FakeSed::default();
        erase(&mut d).unwrap();
        assert!(d.erased);
        assert!(d.sid.is_none());
        assert_eq!(d.log, ["take", "activate", "revert"]);
    }

    #[test]
    fn interrupted_previous_run_is_finished() {
        let mut d = FakeSed {
            sid: Some(OPAL_TEMP_PASSWORD.as_bytes().to_vec()),
            ..Default::default()
        };
        erase(&mut d).unwrap();
        assert!(d.erased);
    }

    #[test]
    fn interrupted_run_with_active_lsp_is_finished() {
        let mut d = FakeSed {
            sid: Some(OPAL_TEMP_PASSWORD.as_bytes().to_vec()),
            lsp_active: true,
            ..Default::default()
        };
        erase(&mut d).unwrap();
        assert!(d.erased);
    }

    #[test]
    fn drive_owned_by_someone_else_fails_with_psid_guidance() {
        let mut d = FakeSed {
            sid: Some(b"their password".to_vec()),
            ..Default::default()
        };
        let err = erase(&mut d).unwrap_err().to_string();
        assert!(err.contains("PSID"), "{err}");
        assert!(!d.erased);
    }

    #[test]
    fn positive_tcg_status_from_revert_is_a_failure() {
        let mut d = FakeSed {
            revert_status: Some(0x3F),
            ..Default::default()
        };
        let err = erase(&mut d).unwrap_err().to_string();
        assert!(err.contains("0x3f") && err.contains("FAIL"), "{err}");
    }

    #[test]
    fn unexpected_activate_errors_stop_the_erase() {
        let mut d = FakeSed {
            activate_failure: Some(OpalFailure::Errno(5)),
            ..Default::default()
        };
        assert!(erase(&mut d).is_err());
        assert!(!d.log.contains(&"revert"));
    }

    fn discovery_buf(features: &[(u16, &[u8])]) -> Vec<u8> {
        let mut buf = vec![0u8; 48];
        for (code, data) in features {
            buf.extend_from_slice(&code.to_be_bytes());
            buf.push(0x10);
            buf.push(data.len() as u8);
            buf.extend_from_slice(data);
        }
        let len = (buf.len() - 4) as u32;
        buf[..4].copy_from_slice(&len.to_be_bytes());
        buf
    }

    #[test]
    fn discovery_detects_opal2_sed() {
        let buf = discovery_buf(&[
            (0x0001, &[0; 12]),
            (0x0002, &[0x09, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            (0x0203, &[0; 16]),
        ]);
        let d = OpalDiscovery::parse(&buf).unwrap();
        assert!(d.is_opal_sed());
        assert!(!d.locking_enabled);
    }

    #[test]
    fn discovery_without_opal_feature_is_not_an_opal_sed() {
        // Pyrite (0x0302): locking without media encryption.
        let buf = discovery_buf(&[(0x0002, &[0x01; 12]), (0x0302, &[0; 16])]);
        assert!(!OpalDiscovery::parse(&buf).unwrap().is_opal_sed());
        assert!(OpalDiscovery::parse(&[0u8; 10]).is_none());
    }

    #[test]
    fn psid_must_look_like_a_psid() {
        let p = std::path::Path::new("/dev/null");
        assert!(psid_revert(p, "short").is_err());
        assert!(psid_revert(p, "0123456789abcdef0123456789abcde!").is_err());
    }
}
