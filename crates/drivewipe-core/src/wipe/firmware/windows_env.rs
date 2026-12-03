//! Which firmware erase commands Microsoft's storage drivers let through.
//!
//! Windows filters destructive commands in its in-box drivers:
//!
//! - **ATA Security** (SET PASSWORD, ERASE PREPARE, ERASE UNIT): since
//!   Windows 8, only under WinPE, and only with the user password
//!   [`super::ata::ATA_TEMP_PASSWORD`].
//! - **NVMe Format NVM** through `IOCTL_STORAGE_PROTOCOL_COMMAND`: WinPE only.
//! - **NVMe Sanitize** through `IOCTL_STORAGE_PROTOCOL_COMMAND`: WinPE only
//!   before Windows 11 and Windows Server 2022.
//!
//! Sources: Microsoft Learn, "Security Group Commands" and "StorNVMe command
//! set support". Offering a command the driver will refuse only produces a
//! confusing failure partway through a wipe, so these rules decide which
//! methods are offered at all.

use super::nvme::NvmeOp;

/// Windows Server 2022 is build 20348 and Windows 11 starts at 22000; every
/// Windows 10 release is below both.
const FIRST_BUILD_WITH_SANITIZE: u32 = 20348;

/// What the running Windows installation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowsEnv {
    pub winpe: bool,
    pub build: u32,
}

impl WindowsEnv {
    pub(crate) fn allows_ata_security(&self) -> bool {
        self.winpe
    }

    pub(crate) fn allows_nvme(&self, op: NvmeOp) -> bool {
        match op {
            NvmeOp::Format { .. } => self.winpe,
            NvmeOp::Sanitize { .. } => self.winpe || self.build >= FIRST_BUILD_WITH_SANITIZE,
        }
    }

    /// Why `op` is unavailable, for the error shown when it is requested
    /// anyway.
    #[cfg(target_os = "windows")]
    pub(crate) fn nvme_refusal(&self, op: NvmeOp) -> &'static str {
        match op {
            NvmeOp::Format { .. } => {
                "Windows only lets NVMe Format through to the drive under WinPE. Boot the \
                 DriveWipe live image or a WinPE environment, or use NVMe Sanitize"
            }
            NvmeOp::Sanitize { .. } => {
                "Windows 10 only lets NVMe Sanitize through to the drive under WinPE (Windows \
                 11 and Windows Server 2022 allow it). Boot the DriveWipe live image or a \
                 WinPE environment"
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) const ATA_REFUSAL: &str = "Windows 8 and later only let ATA Secure Erase through \
     to the drive under WinPE. Boot the DriveWipe live image or a WinPE environment";

/// Detect the running environment once.
#[cfg(target_os = "windows")]
pub(crate) fn current() -> WindowsEnv {
    static ENV: std::sync::OnceLock<WindowsEnv> = std::sync::OnceLock::new();
    *ENV.get_or_init(detect::detect)
}

#[cfg(target_os = "windows")]
mod detect {
    use super::WindowsEnv;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
    };
    use windows::core::{PCWSTR, w};

    pub(super) fn detect() -> WindowsEnv {
        WindowsEnv {
            winpe: key_exists(w!("SYSTEM\\CurrentControlSet\\Control\\MiniNT")),
            build: current_build().unwrap_or(0),
        }
    }

    /// WinPE, and only WinPE, creates this key.
    fn key_exists(path: PCWSTR) -> bool {
        let mut key = HKEY::default();
        // SAFETY: `path` is a static NUL-terminated string and `key` is a
        // valid out-pointer; the handle is closed on success.
        unsafe {
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, Some(0), KEY_READ, &mut key).is_ok() {
                let _ = RegCloseKey(key);
                true
            } else {
                false
            }
        }
    }

    fn current_build() -> Option<u32> {
        let mut buf = [0u16; 32];
        let mut len = std::mem::size_of_val(&buf) as u32;
        // SAFETY: `buf` and `len` describe a writable buffer of `len` bytes,
        // and the key and value names are static NUL-terminated strings.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
                w!("CurrentBuildNumber"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len),
            )
        };
        if status.is_err() {
            return None;
        }
        let chars = (len as usize / 2).min(buf.len());
        let text = String::from_utf16_lossy(&buf[..chars]);
        text.trim_end_matches('\0').trim().parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: NvmeOp = NvmeOp::Format { ses: 1 };
    const SANITIZE: NvmeOp = NvmeOp::Sanitize { sanact: 2 };

    #[test]
    fn windows_10_desktop_allows_neither() {
        let env = WindowsEnv {
            winpe: false,
            build: 19045,
        };
        assert!(!env.allows_ata_security());
        assert!(!env.allows_nvme(FORMAT));
        assert!(!env.allows_nvme(SANITIZE));
    }

    #[test]
    fn windows_11_and_server_2022_allow_sanitize_only() {
        for build in [20348, 22000, 26100] {
            let env = WindowsEnv {
                winpe: false,
                build,
            };
            assert!(env.allows_nvme(SANITIZE), "{build}");
            assert!(!env.allows_nvme(FORMAT), "{build}");
            assert!(!env.allows_ata_security(), "{build}");
        }
    }

    #[test]
    fn winpe_allows_everything() {
        let env = WindowsEnv {
            winpe: true,
            build: 19041,
        };
        assert!(env.allows_ata_security());
        assert!(env.allows_nvme(FORMAT));
        assert!(env.allows_nvme(SANITIZE));
    }

    /// Runs the real registry detection. CI and developer machines are full
    /// Windows installs, never WinPE, and every supported release is newer
    /// than Windows 8 (build 9200).
    #[cfg(target_os = "windows")]
    #[test]
    fn detects_the_running_windows() {
        let env = current();
        assert!(!env.winpe, "{env:?}");
        assert!(env.build > 9200, "{env:?}");
    }

    #[test]
    fn unknown_build_is_treated_as_oldest() {
        let env = WindowsEnv {
            winpe: false,
            build: 0,
        };
        assert!(!env.allows_nvme(SANITIZE));
    }
}
