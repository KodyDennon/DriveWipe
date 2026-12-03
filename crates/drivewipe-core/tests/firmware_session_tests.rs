//! End-to-end session tests for firmware erases, hybrid methods and resume,
//! using an in-memory drive whose "controller" the test controls.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use crossbeam_channel::Sender;
use uuid::Uuid;

use drivewipe_core::config::DriveWipeConfig;
use drivewipe_core::error::{DriveWipeError, Result};
use drivewipe_core::io::RawDeviceIo;
use drivewipe_core::progress::ProgressEvent;
use drivewipe_core::resume::WipeState;
use drivewipe_core::session::{CancellationToken, WipeSession};
use drivewipe_core::types::*;
use drivewipe_core::wipe::patterns::{PatternGenerator, RandomFill, ZeroFill};
use drivewipe_core::wipe::{StageReport, WipeMethod};

const SIZE: usize = 16 * 1024 * 1024;

/// A drive whose media is shared with the fake controller below.
struct SharedDrive {
    media: Arc<Mutex<Vec<u8>>>,
    /// Cancel the session after this many writes.
    cancel_after: Option<(usize, Arc<Mutex<usize>>, CancellationToken)>,
}

impl SharedDrive {
    fn new() -> Self {
        Self {
            media: Arc::new(Mutex::new(vec![0x5Au8; SIZE])),
            cancel_after: None,
        }
    }
}

impl RawDeviceIo for SharedDrive {
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<usize> {
        let mut m = self.media.lock().unwrap();
        let start = offset as usize;
        let end = (start + buf.len()).min(m.len());
        m[start..end].copy_from_slice(&buf[..end - start]);
        if let Some((limit, count, token)) = &self.cancel_after {
            let mut c = count.lock().unwrap();
            *c += 1;
            if *c == *limit {
                token.cancel();
            }
        }
        Ok(end - start)
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let m = self.media.lock().unwrap();
        let start = offset as usize;
        let end = (start + buf.len()).min(m.len());
        buf[..end - start].copy_from_slice(&m[start..end]);
        Ok(end - start)
    }
    fn capacity(&self) -> u64 {
        SIZE as u64
    }
    fn block_size(&self) -> u32 {
        512
    }
    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Controller {
    /// Erases every block.
    Erases,
    /// Erases only the first half (a controller that stops early).
    ErasesHalf,
    /// Reports success without touching the media.
    Lies,
    /// Rejects the command.
    Rejects,
}

struct FakeFirmwareMethod {
    media: Arc<Mutex<Vec<u8>>>,
    controller: Controller,
}

#[async_trait]
impl WipeMethod for FakeFirmwareMethod {
    fn id(&self) -> &str {
        "fake-sanitize"
    }
    fn name(&self) -> &str {
        "Fake Sanitize"
    }
    fn description(&self) -> &str {
        "test"
    }
    fn pass_count(&self) -> u32 {
        1
    }
    fn pattern_for_pass(&self, _pass: u32) -> Box<dyn PatternGenerator + Send> {
        Box::new(ZeroFill)
    }
    fn includes_verification(&self) -> bool {
        true
    }
    fn is_firmware(&self) -> bool {
        true
    }
    fn sanitization_level(&self, _drive: &DriveInfo) -> SanitizationLevel {
        SanitizationLevel::Purge
    }
    async fn execute_firmware(
        &self,
        _drive: &DriveInfo,
        _session_id: Uuid,
        _progress_tx: &Sender<ProgressEvent>,
    ) -> Option<Result<StageReport>> {
        let mut m = self.media.lock().unwrap();
        let half = m.len() / 2;
        match self.controller {
            Controller::Erases => m.fill(0),
            Controller::ErasesHalf => m[..half].fill(0),
            Controller::Lies => {}
            Controller::Rejects => {
                return Some(Err(DriveWipeError::FirmwareError {
                    reason: "Invalid Field in Command".into(),
                }));
            }
        }
        Some(Ok(StageReport {
            notes: vec!["Fake Sanitize completed".into()],
            warnings: vec![],
            firmware_level: Some(SanitizationLevel::Purge),
        }))
    }
}

fn drive_info() -> DriveInfo {
    DriveInfo {
        path: PathBuf::from("/dev/fake"),
        model: "FakeDrive".into(),
        serial: "FAKE-0001".into(),
        firmware_rev: "1".into(),
        capacity: SIZE as u64,
        block_size: 512,
        physical_block_size: None,
        drive_type: DriveType::Nvme,
        transport: Transport::Nvme,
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

fn config(dir: &tempfile::TempDir) -> DriveWipeConfig {
    DriveWipeConfig {
        sessions_dir: dir.path().to_path_buf(),
        ..DriveWipeConfig::default()
    }
}

async fn run_firmware(controller: Controller) -> WipeResult {
    let dir = tempfile::tempdir().unwrap();
    let mut drive = SharedDrive::new();
    let method = FakeFirmwareMethod {
        media: drive.media.clone(),
        controller,
    };
    let session = WipeSession::new(drive_info(), Box::new(method), config(&dir));
    let (tx, _rx) = crossbeam_channel::unbounded();
    session
        .execute(&mut drive, &tx, &CancellationToken::new(), None)
        .await
        .unwrap()
}

#[tokio::test]
async fn verified_firmware_erase_reaches_purge() {
    let r = run_firmware(Controller::Erases).await;
    assert_eq!(r.outcome, WipeOutcome::Success);
    assert_eq!(r.verification_passed, Some(true));
    assert_eq!(r.sanitization_level, SanitizationLevel::Purge);
    assert!(r.verification_method.unwrap().contains("Marker sampling"));
    assert!(!r.tool_version.is_empty());
}

#[tokio::test]
async fn controller_that_lies_is_caught() {
    let r = run_firmware(Controller::Lies).await;
    assert_eq!(r.outcome, WipeOutcome::Failed);
    assert_eq!(r.verification_passed, Some(false));
    assert_eq!(r.sanitization_level, SanitizationLevel::None);
    assert!(
        r.errors.iter().any(|e| e.contains("survived")),
        "{:?}",
        r.errors
    );
}

#[tokio::test]
async fn partial_erase_is_caught() {
    let r = run_firmware(Controller::ErasesHalf).await;
    assert_eq!(r.outcome, WipeOutcome::Failed);
    assert_eq!(r.sanitization_level, SanitizationLevel::None);
}

#[tokio::test]
async fn rejected_command_fails() {
    let r = run_firmware(Controller::Rejects).await;
    assert_eq!(r.outcome, WipeOutcome::Failed);
    assert_eq!(r.sanitization_level, SanitizationLevel::None);
    assert!(r.errors[0].contains("Invalid Field"));
}

/// A firmware method that cannot run on the drive must refuse before the
/// marker blocks are written, so a refused wipe leaves the drive untouched.
#[tokio::test]
async fn refused_firmware_method_writes_nothing() {
    for (method_id, transport) in [
        ("nvme-sanitize-block", Transport::Sata),
        ("ata-erase", Transport::Nvme),
        ("tcg-opal", Transport::Sata),
        ("nist-800-88-purge", Transport::Usb),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut drive = SharedDrive::new();
        let mut info = drive_info();
        info.transport = transport;
        let method = drivewipe_core::wipe::WipeMethodRegistry::new()
            .into_method(method_id)
            .unwrap();
        let session = WipeSession::new(info, method, config(&dir));
        let (tx, _rx) = crossbeam_channel::unbounded();
        let err = session
            .execute(&mut drive, &tx, &CancellationToken::new(), None)
            .await
            .expect_err(method_id);
        assert!(
            matches!(err, DriveWipeError::FirmwareNotSupported { .. }),
            "{method_id}: {err}"
        );
        assert!(
            drive.media.lock().unwrap().iter().all(|&b| b == 0x5A),
            "{method_id} wrote to the drive before refusing"
        );
    }
}

/// Hybrid: optional controller sanitize, then a random pass and a zero pass.
struct Hybrid {
    pre: StageReport,
}

#[async_trait]
impl WipeMethod for Hybrid {
    fn id(&self) -> &str {
        "hybrid"
    }
    fn name(&self) -> &str {
        "Hybrid"
    }
    fn description(&self) -> &str {
        "test"
    }
    fn pass_count(&self) -> u32 {
        2
    }
    fn pattern_for_pass(&self, pass: u32) -> Box<dyn PatternGenerator + Send> {
        if pass == 0 {
            Box::new(RandomFill::new())
        } else {
            Box::new(ZeroFill)
        }
    }
    fn includes_verification(&self) -> bool {
        true
    }
    async fn before_passes(
        &self,
        _drive: &DriveInfo,
        _session_id: Uuid,
        _progress_tx: &Sender<ProgressEvent>,
    ) -> StageReport {
        self.pre.clone()
    }
}

async fn run_hybrid(pre: StageReport) -> WipeResult {
    let dir = tempfile::tempdir().unwrap();
    let mut drive = SharedDrive::new();
    let session = WipeSession::new(drive_info(), Box::new(Hybrid { pre }), config(&dir));
    let (tx, _rx) = crossbeam_channel::unbounded();
    session
        .execute(&mut drive, &tx, &CancellationToken::new(), None)
        .await
        .unwrap()
}

#[tokio::test]
async fn hybrid_with_completed_sanitize_is_purge_without_warnings() {
    let r = run_hybrid(StageReport {
        notes: vec!["Controller sanitize via X completed".into()],
        warnings: vec![],
        firmware_level: Some(SanitizationLevel::Purge),
    })
    .await;
    assert_eq!(r.outcome, WipeOutcome::Success, "{:?}", r.warnings);
    assert_eq!(r.sanitization_level, SanitizationLevel::Purge);
    assert_eq!(r.notes[0], "Controller sanitize via X completed");
}

#[tokio::test]
async fn hybrid_whose_sanitize_failed_is_only_clear() {
    let r = run_hybrid(StageReport::warning("Controller sanitize via X failed")).await;
    assert_eq!(r.outcome, WipeOutcome::SuccessWithWarnings);
    assert_eq!(r.sanitization_level, SanitizationLevel::Clear);
}

#[tokio::test]
async fn unremoved_hidden_area_claims_no_level() {
    let mut r = run_hybrid(StageReport::default()).await;
    assert_eq!(r.sanitization_level, SanitizationLevel::Clear);
    r.mark_incomplete("HPA could not be removed");
    assert_eq!(r.outcome, WipeOutcome::SuccessWithWarnings);
    assert_eq!(r.sanitization_level, SanitizationLevel::None);
}

/// Pre-pass stage that counts how often it runs.
struct CountingHybrid {
    runs: Arc<Mutex<u32>>,
}

#[async_trait]
impl WipeMethod for CountingHybrid {
    fn id(&self) -> &str {
        "counting-hybrid"
    }
    fn name(&self) -> &str {
        "Counting Hybrid"
    }
    fn description(&self) -> &str {
        "test"
    }
    fn pass_count(&self) -> u32 {
        1
    }
    fn pattern_for_pass(&self, _pass: u32) -> Box<dyn PatternGenerator + Send> {
        Box::new(RandomFill::new())
    }
    fn includes_verification(&self) -> bool {
        true
    }
    async fn before_passes(
        &self,
        _drive: &DriveInfo,
        _session_id: Uuid,
        _progress_tx: &Sender<ProgressEvent>,
    ) -> StageReport {
        *self.runs.lock().unwrap() += 1;
        StageReport {
            notes: vec!["sanitized".into()],
            warnings: vec![],
            firmware_level: Some(SanitizationLevel::Purge),
        }
    }
}

#[tokio::test]
async fn resumed_random_pass_continues_its_keystream_and_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let runs = Arc::new(Mutex::new(0));
    let cancel = CancellationToken::new();

    // First run: interrupted part-way through the random pass.
    let mut drive = SharedDrive::new();
    drive.cancel_after = Some((2, Arc::new(Mutex::new(0)), cancel.clone_token()));
    let session = WipeSession::new(
        drive_info(),
        Box::new(CountingHybrid { runs: runs.clone() }),
        config(&dir),
    );
    let (tx, _rx) = crossbeam_channel::unbounded();
    let first = session
        .execute(&mut drive, &tx, &cancel, None)
        .await
        .unwrap();
    assert_eq!(first.outcome, WipeOutcome::Cancelled);

    let state = WipeState::find_for_drive_and_method(dir.path(), &drive_info(), "counting-hybrid")
        .unwrap()
        .expect("state saved");
    assert!(state.bytes_written_this_pass > 0);
    assert!(state.pass_seed.is_some());
    assert!(state.pre_passes_done);

    // Second run: resume on the same media.
    drive.cancel_after = None;
    let session = WipeSession::new(
        drive_info(),
        Box::new(CountingHybrid { runs: runs.clone() }),
        config(&dir),
    );
    let resumed = session
        .execute(&mut drive, &tx, &CancellationToken::new(), Some(state))
        .await
        .unwrap();

    assert_eq!(
        resumed.outcome,
        WipeOutcome::Success,
        "{:?}",
        resumed.warnings
    );
    assert_eq!(resumed.verification_passed, Some(true));
    assert_eq!(
        *runs.lock().unwrap(),
        1,
        "sanitize must not repeat on resume"
    );
    assert_eq!(resumed.sanitization_level, SanitizationLevel::Purge);
}

#[tokio::test]
async fn resume_without_recorded_seed_restarts_the_pass() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let mut drive = SharedDrive::new();
    drive.cancel_after = Some((2, Arc::new(Mutex::new(0)), cancel.clone_token()));
    let runs = Arc::new(Mutex::new(0));
    let session = WipeSession::new(
        drive_info(),
        Box::new(CountingHybrid { runs: runs.clone() }),
        config(&dir),
    );
    let (tx, _rx) = crossbeam_channel::unbounded();
    session
        .execute(&mut drive, &tx, &cancel, None)
        .await
        .unwrap();

    // A state file written by an older DriveWipe has no seed.
    let mut state = WipeState::find_incomplete(dir.path()).unwrap().remove(0);
    state.pass_seed = None;

    drive.cancel_after = None;
    let session = WipeSession::new(
        drive_info(),
        Box::new(CountingHybrid { runs }),
        config(&dir),
    );
    let resumed = session
        .execute(&mut drive, &tx, &CancellationToken::new(), Some(state))
        .await
        .unwrap();
    assert_eq!(resumed.verification_passed, Some(true));
    assert!(resumed.notes.iter().any(|n| n.contains("restarted")));
}
