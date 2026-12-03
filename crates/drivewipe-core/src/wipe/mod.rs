//! Wipe methods, pattern generators, and the method registry.

pub mod crypto_erase;
pub mod custom;
pub mod drivewipe_secure;
pub mod firmware;
pub mod nist_purge;
pub mod patterns;
pub mod software;

use async_trait::async_trait;
use crossbeam_channel::Sender;
use uuid::Uuid;

use patterns::PatternGenerator;

use self::custom::CustomWipeMethod;
use self::firmware::FirmwareWipe;
use crate::error::Result;
use crate::progress::ProgressEvent;
use crate::types::{DriveInfo, SanitizationLevel};

/// What a stage around the overwrite passes (or a firmware erase) reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StageReport {
    /// Informational notes for the report (what ran, what it reached).
    pub notes: Vec<String>,
    /// Problems worth surfacing; these make the outcome "with warnings".
    pub warnings: Vec<String>,
    /// Level reached by a controller command that completed in this stage.
    pub firmware_level: Option<SanitizationLevel>,
}

impl StageReport {
    pub fn note(msg: impl Into<String>) -> Self {
        Self {
            notes: vec![msg.into()],
            ..Self::default()
        }
    }

    pub fn warning(msg: impl Into<String>) -> Self {
        Self {
            warnings: vec![msg.into()],
            ..Self::default()
        }
    }
}

// ── WipeMethod trait ─────────────────────────────────────────────────────────

/// Describes a data-destruction method composed of one or more overwrite passes.
///
/// Each pass writes a specific pattern (zeros, ones, random bytes, or a
/// repeating sequence) across the entire device surface. Software methods
/// implement this trait directly; firmware methods set [`is_firmware`](WipeMethod::is_firmware) to
/// `true` and delegate to the drive controller.
#[async_trait]
pub trait WipeMethod: Send + Sync {
    /// Machine-readable identifier (e.g. `"dod-short"`, `"gutmann"`).
    fn id(&self) -> &str;

    /// Human-readable name shown in the UI and reports.
    fn name(&self) -> &str;

    /// Longer description of the method and its provenance.
    fn description(&self) -> &str;

    /// Total number of overwrite passes.
    fn pass_count(&self) -> u32;

    /// Returns a [`PatternGenerator`] for the given zero-indexed pass number.
    fn pattern_for_pass(&self, pass: u32) -> Box<dyn PatternGenerator + Send>;

    /// Whether the method specification calls for a verification read-back
    /// after all passes complete.
    fn includes_verification(&self) -> bool;

    /// Returns `true` if this method delegates to a firmware command rather
    /// than performing software overwrites.
    fn is_firmware(&self) -> bool {
        false
    }

    /// The NIST SP 800-88 level this method reaches on `drive` when it
    /// completes and its verification passes. Host overwrites reach Clear;
    /// device sanitize commands override this.
    fn sanitization_level(&self, _drive: &DriveInfo) -> SanitizationLevel {
        SanitizationLevel::Clear
    }

    /// Check that a firmware method can run on `drive`, before anything is
    /// written to it. Marker verification writes to the drive ahead of the
    /// erase, so a method that is going to refuse must refuse first.
    fn firmware_preflight(&self, _drive: &DriveInfo) -> Result<()> {
        Ok(())
    }

    /// Execute a firmware-level erase, if this method is firmware-backed.
    ///
    /// Software methods return `None` (the default). Firmware methods return
    /// `Some(Ok(report))` on success or `Some(Err(...))` on failure, causing
    /// [`WipeSession::execute()`](crate::session::WipeSession::execute) to skip the software write loop entirely.
    async fn execute_firmware(
        &self,
        _drive: &DriveInfo,
        _session_id: Uuid,
        _progress_tx: &Sender<ProgressEvent>,
    ) -> Option<Result<StageReport>> {
        None
    }

    /// Best-effort work performed before the overwrite passes begin.
    ///
    /// Used by hybrid methods to reach storage the host cannot address, such as
    /// a controller-level sanitize over spare and overprovisioned blocks.
    /// Failures are advisory: an unsupported command degrades to a warning and
    /// the overwrite passes still carry the wipe. A controller command that
    /// completes reports its level in [`StageReport::firmware_level`].
    async fn before_passes(
        &self,
        _drive: &DriveInfo,
        _session_id: Uuid,
        _progress_tx: &Sender<ProgressEvent>,
    ) -> StageReport {
        StageReport::default()
    }

    /// Best-effort work performed after the overwrite passes, before
    /// verification.
    ///
    /// Anything done here must leave the surface matching the final pass, since
    /// verification still has to pass afterwards.
    async fn after_passes(
        &self,
        _drive: &DriveInfo,
        _session_id: Uuid,
        _progress_tx: &Sender<ProgressEvent>,
    ) -> StageReport {
        StageReport::default()
    }
}

// ── FirmwareMethodAdapter ────────────────────────────────────────────────────

/// Wraps a [`FirmwareWipe`] implementor so it can be stored in the
/// [`WipeMethodRegistry`] alongside software methods.
///
/// The adapter delegates metadata (`id`, `name`, `description`) to the inner
/// firmware method.  Because firmware erases are a single atomic operation
/// handled by the drive controller, `pass_count()` returns 1 and
/// `pattern_for_pass()` returns a placeholder `ZeroFill` (it is never used
/// for actual I/O).
pub struct FirmwareMethodAdapter {
    inner: Box<dyn FirmwareWipe>,
}

impl FirmwareMethodAdapter {
    /// Create a new adapter wrapping the given firmware wipe method.
    pub fn new(inner: Box<dyn FirmwareWipe>) -> Self {
        Self { inner }
    }

    /// Borrow the underlying [`FirmwareWipe`] implementation.
    pub fn inner(&self) -> &dyn FirmwareWipe {
        self.inner.as_ref()
    }
}

#[async_trait]
impl WipeMethod for FirmwareMethodAdapter {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn pass_count(&self) -> u32 {
        1
    }

    fn pattern_for_pass(&self, _pass: u32) -> Box<dyn PatternGenerator + Send> {
        // Placeholder -- firmware erases never use host-side pattern generation.
        Box::new(patterns::ZeroFill)
    }

    /// The session verifies every firmware erase by marker sampling.
    fn includes_verification(&self) -> bool {
        true
    }

    fn is_firmware(&self) -> bool {
        true
    }

    fn sanitization_level(&self, drive: &DriveInfo) -> SanitizationLevel {
        self.inner.sanitization_level(drive)
    }

    fn firmware_preflight(&self, drive: &DriveInfo) -> Result<()> {
        if !self.inner.is_supported(drive) {
            return Err(crate::error::DriveWipeError::FirmwareNotSupported {
                reason: self.inner.unsupported_reason(drive),
            });
        }
        self.inner.probe(drive)
    }

    async fn execute_firmware(
        &self,
        drive: &DriveInfo,
        session_id: Uuid,
        progress_tx: &Sender<ProgressEvent>,
    ) -> Option<Result<StageReport>> {
        let name = self.inner.name().to_string();
        let level = self.inner.sanitization_level(drive);
        Some(
            self.inner
                .execute(drive, session_id, progress_tx)
                .await
                .map(|()| StageReport {
                    notes: vec![format!("{name} completed")],
                    warnings: vec![],
                    firmware_level: Some(level),
                }),
        )
    }
}

// ── WipeMethodRegistry ───────────────────────────────────────────────────────

/// Central registry of available wipe methods.
///
/// Created with all built-in software methods pre-registered. Custom and
/// firmware methods can be added at runtime via [`register`](Self::register).
pub struct WipeMethodRegistry {
    methods: Vec<Box<dyn WipeMethod>>,
}

impl WipeMethodRegistry {
    /// Create a new registry with all built-in software *and* firmware methods
    /// registered.
    pub fn new() -> Self {
        let mut registry = Self {
            methods: software::all_software_methods(),
        };
        registry.register_firmware_methods();
        registry.register_drivewipe_secure_methods();
        registry.register(Box::new(nist_purge::Nist80088PurgeMethod));
        registry
    }

    /// Register an additional wipe method (custom or firmware-backed).
    pub fn register(&mut self, method: Box<dyn WipeMethod>) {
        self.methods.push(method);
    }

    /// Register all built-in firmware wipe methods via [`FirmwareMethodAdapter`].
    pub fn register_firmware_methods(&mut self) {
        let firmware_methods: Vec<Box<dyn FirmwareWipe>> = vec![
            Box::new(firmware::ata::AtaSecureErase),
            Box::new(firmware::ata::AtaEnhancedSecureErase),
            Box::new(firmware::nvme::NvmeFormatUserData),
            Box::new(firmware::nvme::NvmeFormatCrypto),
            Box::new(firmware::nvme::NvmeSanitizeBlock),
            Box::new(firmware::nvme::NvmeSanitizeCrypto),
            Box::new(firmware::nvme::NvmeSanitizeOverwrite),
            Box::new(crypto_erase::TcgOpalCryptoErase),
        ];

        for fw in firmware_methods {
            self.methods.push(Box::new(FirmwareMethodAdapter::new(fw)));
        }
    }

    /// Register the DriveWipe Secure wipe methods for each drive type.
    pub fn register_drivewipe_secure_methods(&mut self) {
        self.methods
            .push(Box::new(drivewipe_secure::DriveWipeSecureHdd));
        self.methods
            .push(Box::new(drivewipe_secure::DriveWipeSecureSataSsd));
        self.methods
            .push(Box::new(drivewipe_secure::DriveWipeSecureNvme));
        self.methods
            .push(Box::new(drivewipe_secure::DriveWipeSecureUsb));
    }

    /// Register user-defined custom wipe methods from the application
    /// configuration.
    pub fn register_custom_methods(&mut self, config: &crate::config::DriveWipeConfig) {
        for method_cfg in &config.custom_methods {
            self.methods
                .push(Box::new(CustomWipeMethod::from_config(method_cfg.clone())));
        }
    }

    /// Look up a method by its identifier string.
    pub fn get(&self, id: &str) -> Option<&dyn WipeMethod> {
        self.methods
            .iter()
            .find(|m| m.id() == id)
            .map(|m| m.as_ref())
    }

    /// Return a slice of all registered methods.
    pub fn list(&self) -> &[Box<dyn WipeMethod>] {
        &self.methods
    }

    /// Consume the registry and return a specific method by its identifier string.
    pub fn into_method(self, id: &str) -> Option<Box<dyn WipeMethod>> {
        self.methods.into_iter().find(|m| m.id() == id)
    }
}

impl Default for WipeMethodRegistry {
    fn default() -> Self {
        Self::new()
    }
}
