use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{DriveWipeError, Result};
use crate::types::{DriveInfo, SanitizationLevel};

/// Seed of the random pass in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassSeed {
    /// 1-indexed pass the seed belongs to.
    pub pass: u32,
    pub key: [u8; 32],
    pub nonce: [u8; 16],
}

/// Serializable snapshot of an in-progress wipe session, persisted to disk
/// so that an interrupted wipe can be resumed from the last checkpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WipeState {
    pub session_id: Uuid,
    pub device_path: PathBuf,
    pub device_serial: String,
    pub device_model: String,
    pub device_capacity: u64,
    pub method_id: String,
    pub current_pass: u32,
    pub total_passes: u32,
    pub bytes_written_this_pass: u64,
    pub total_bytes_written: u64,
    pub started_at: DateTime<Utc>,
    pub last_updated: DateTime<Utc>,
    pub verify_after: bool,
    /// Seed of the random pass in progress, so a resumed pass continues the
    /// same keystream and still verifies.
    #[serde(default)]
    pub pass_seed: Option<PassSeed>,
    /// Whether the method's pre-pass stage (e.g. a controller sanitize) has
    /// already run; it is not repeated on resume.
    #[serde(default)]
    pub pre_passes_done: bool,
    /// Level a pre-pass controller sanitize reached.
    #[serde(default)]
    pub firmware_level: Option<SanitizationLevel>,
    /// Notes from stages that already ran.
    #[serde(default)]
    pub stage_notes: Vec<String>,
    /// Warnings from stages that already ran.
    #[serde(default)]
    pub stage_warnings: Vec<String>,
}

impl WipeState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: Uuid,
        device_path: PathBuf,
        device_serial: String,
        device_model: String,
        device_capacity: u64,
        method_id: String,
        total_passes: u32,
        verify_after: bool,
    ) -> Self {
        let now = Utc::now();
        Self {
            session_id,
            device_path,
            device_serial,
            device_model,
            device_capacity,
            method_id,
            current_pass: 1,
            total_passes,
            bytes_written_this_pass: 0,
            total_bytes_written: 0,
            started_at: now,
            last_updated: now,
            verify_after,
            pass_seed: None,
            pre_passes_done: false,
            firmware_level: None,
            stage_notes: Vec::new(),
            stage_warnings: Vec::new(),
        }
    }

    /// Whether this state was recorded for exactly this drive.
    ///
    /// A serial alone is not enough: USB bridges and some virtual disks report
    /// an empty or shared serial, and resuming onto the wrong drive would
    /// leave the real target partly unwiped. Serial, model and capacity must
    /// all match, and an empty serial never matches.
    pub fn matches_drive(&self, drive: &DriveInfo) -> bool {
        let serial = drive.serial.trim();
        !serial.is_empty()
            && self.device_serial.trim() == serial
            && self.device_model.trim() == drive.model.trim()
            && self.device_capacity == drive.capacity
    }

    /// Save state to a file in the sessions directory as JSON.
    pub fn save(&self, sessions_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(sessions_dir).map_err(|e| DriveWipeError::Io {
            path: sessions_dir.to_path_buf(),
            source: e,
        })?;

        // Set restrictive permissions on the sessions directory (Unix only).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(sessions_dir, std::fs::Permissions::from_mode(0o700));
        }

        let path = Self::state_path(sessions_dir, self.session_id);
        let json = serde_json::to_string_pretty(self)?;

        std::fs::write(&path, json).map_err(|e| DriveWipeError::Io {
            path: path.clone(),
            source: e,
        })?;

        // Set restrictive permissions on the state file (Unix only).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }

        Ok(())
    }

    /// Load state from a file.
    pub fn load(path: &Path) -> Result<Self> {
        let contents = std::fs::read_to_string(path).map_err(|e| DriveWipeError::Io {
            path: path.to_path_buf(),
            source: e,
        })?;

        let state: Self = serde_json::from_str(&contents)?;
        Ok(state)
    }

    /// Find all incomplete sessions in the sessions directory.
    pub fn find_incomplete(sessions_dir: &Path) -> Result<Vec<Self>> {
        let mut results = Vec::new();

        if !sessions_dir.exists() {
            return Ok(results);
        }

        let entries = std::fs::read_dir(sessions_dir).map_err(|e| DriveWipeError::Io {
            path: sessions_dir.to_path_buf(),
            source: e,
        })?;

        for entry in entries {
            let entry = entry.map_err(|e| DriveWipeError::Io {
                path: sessions_dir.to_path_buf(),
                source: e,
            })?;

            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("state") {
                match Self::load(&path) {
                    Ok(state) => results.push(state),
                    Err(e) => {
                        log::warn!("Failed to load state file {}: {e}", path.display());
                    }
                }
            }
        }

        Ok(results)
    }

    /// Find a resumable session recorded for exactly this drive.
    pub fn find_for_drive(sessions_dir: &Path, drive: &DriveInfo) -> Result<Option<Self>> {
        let all = Self::find_incomplete(sessions_dir)?;
        Ok(all.into_iter().find(|s| s.matches_drive(drive)))
    }

    /// Find a resumable session for exactly this drive and wipe method.
    pub fn find_for_drive_and_method(
        sessions_dir: &Path,
        drive: &DriveInfo,
        method_id: &str,
    ) -> Result<Option<Self>> {
        let all = Self::find_incomplete(sessions_dir)?;
        Ok(all
            .into_iter()
            .find(|s| s.matches_drive(drive) && s.method_id == method_id))
    }

    /// Delete the state file (called on completion).
    pub fn cleanup(&self, sessions_dir: &Path) -> Result<()> {
        let path = Self::state_path(sessions_dir, self.session_id);
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| DriveWipeError::Io {
                path: path.clone(),
                source: e,
            })?;
        }
        Ok(())
    }

    /// Update the state with new progress.
    pub fn update_progress(&mut self, pass: u32, bytes_written_this_pass: u64, total_written: u64) {
        self.current_pass = pass;
        self.bytes_written_this_pass = bytes_written_this_pass;
        self.total_bytes_written = total_written;
        self.last_updated = Utc::now();
    }

    /// Compute the state file path for a given session.
    pub fn state_path(sessions_dir: &Path, session_id: Uuid) -> PathBuf {
        sessions_dir.join(format!("{session_id}.state"))
    }
}
