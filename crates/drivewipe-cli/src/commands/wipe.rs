use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use crossbeam_channel;

use drivewipe_core::config::DriveWipeConfig;
use drivewipe_core::drive::create_enumerator;
use drivewipe_core::progress::ProgressEvent;
use drivewipe_core::report::data::WipeReport;
use drivewipe_core::report::json::JsonReportGenerator;
use drivewipe_core::resume::WipeState;
use drivewipe_core::session::{CancellationToken, WipeSession};
use drivewipe_core::types::*;
use drivewipe_core::wipe::WipeMethodRegistry;

use crate::confirm;
use crate::progress::WipeProgressDisplay;

/// The identity a drive was confirmed with, so a wipe started later (from the
/// queue) only proceeds on that same physical drive.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExpectedDrive {
    pub serial: String,
    pub model: String,
    pub capacity: u64,
}

impl ExpectedDrive {
    pub fn of(drive: &DriveInfo) -> Self {
        Self {
            serial: drive.serial.trim().to_string(),
            model: drive.model.trim().to_string(),
            capacity: drive.capacity,
        }
    }

    pub fn matches(&self, drive: &DriveInfo) -> bool {
        !self.serial.is_empty() && *self == Self::of(drive)
    }
}

/// Execute `drivewipe wipe`.
#[allow(clippy::too_many_arguments)]
pub async fn run(
    config: &DriveWipeConfig,
    cancel_token: &Arc<CancellationToken>,
    device: &str,
    method_id: &str,
    force: bool,
    yes_i_know: bool,
    verify_override: Option<bool>,
    verify_each_pass: bool,
    report_pdf: Option<&str>,
    dry_run: bool,
    expected_drive: Option<&ExpectedDrive>,
) -> Result<()> {
    // ── Argument validation ─────────────────────────────────────────────
    if force && !yes_i_know {
        bail!(
            "--force requires --yes-i-know-what-im-doing to confirm \
             you understand the consequences"
        );
    }

    // ── Resolve wipe method ─────────────────────────────────────────────
    let registry = WipeMethodRegistry::new();
    let method_ref = registry
        .get(method_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown wipe method: {method_id}"))?;

    let method_name = method_ref.name().to_string();
    let pass_count = method_ref.pass_count();
    let is_firmware = method_ref.is_firmware();
    let verification_mandated = method_ref.includes_verification();

    // ── Inspect the device ──────────────────────────────────────────────
    let enumerator = create_enumerator();
    let device_path = Path::new(device);
    let drive_info = enumerator
        .inspect(device_path)
        .await
        .with_context(|| format!("Failed to inspect device {device}"))?;

    // ── Safety checks ───────────────────────────────────────────────────
    if let Some(expected) = expected_drive
        && !expected.matches(&drive_info)
    {
        bail!(
            "{device} is not the drive that was confirmed for this wipe (expected serial {:?}, \
             model {:?}, {} bytes; found serial {:?}, model {:?}, {} bytes). Nothing was written.",
            expected.serial,
            expected.model,
            expected.capacity,
            drive_info.serial,
            drive_info.model,
            drive_info.capacity,
        );
    }

    if drive_info.is_boot_drive {
        bail!(
            "Refusing to wipe boot/system drive {}. \
             Remove the drive from the running system first.",
            drive_info.path.display()
        );
    }

    if drive_info.drive_type == DriveType::Ssd && !is_firmware {
        eprintln!(
            "{} {} is an SSD. Software overwrite methods may not sanitise \
             all flash cells. Consider using a firmware-based method \
             (e.g., ata-erase-enhanced, nvme-format-crypto) for full sanitisation.",
            console::style("warning:").yellow().bold(),
            drive_info.path.display(),
        );
    }

    if drive_info.transport == Transport::Usb {
        eprintln!(
            "{} {} is connected via USB. Performance may be limited and \
             firmware erase commands may not be passed through the USB bridge.",
            console::style("warning:").yellow().bold(),
            drive_info.path.display(),
        );
    }

    if drive_info.ata_security == AtaSecurityState::Frozen {
        eprintln!(
            "{} ATA security is FROZEN on {}. Firmware erase commands will \
             fail. Suspend and resume the system to unfreeze, or use a \
             software wipe method.",
            console::style("warning:").yellow().bold(),
            drive_info.path.display(),
        );
        if is_firmware {
            bail!(
                "Cannot execute firmware erase on a frozen drive. \
                 Suspend/resume the machine or use a software method."
            );
        }
    }

    // A firmware method that cannot run here must refuse now, before the
    // hidden-area sweep or marker setup writes anything to the drive.
    method_ref
        .firmware_preflight(&drive_info)
        .map_err(|e| anyhow::anyhow!("{e}. Nothing was written to {device}."))?;

    // ── Confirmation ────────────────────────────────────────────────────
    if dry_run {
        println!(
            "{} Dry run mode -- no data will be written.",
            console::style("[DRY RUN]").cyan().bold(),
        );
    }

    if !force {
        let confirmed = confirm::run_confirmation(&drive_info, &method_name)?;
        if !confirmed {
            println!("Wipe cancelled.");
            return Ok(());
        }
    }

    if dry_run {
        println!();
        println!(
            "Would wipe {} ({}) with method \"{}\" ({} pass(es)).",
            drive_info.path.display(),
            drive_info.capacity_display(),
            method_name,
            pass_count,
        );
        println!(
            "Verification after wipe: {}",
            match (verification_mandated, verify_override) {
                (true, _) => "yes (required by this method's specification)",
                (false, Some(true)) => "yes (override)",
                (false, Some(false)) => "no (override)",
                (false, None) if config.auto_verify => "yes (config default)",
                (false, None) => "no (config default)",
            }
        );
        if verify_each_pass || config.verify_each_pass {
            println!("Verification scope       : every pass (full surface read-back per pass)");
        }
        println!("Dry run complete. No data was modified.");
        return Ok(());
    }

    // ── Clear hidden areas ──────────────────────────────────────────────
    // Must happen before the device is opened: the handle caches the capacity
    // it saw at open time, so an HPA removed afterwards would leave the wipe
    // still covering only the smaller, visible region.
    let mut drive_info = drive_info;
    let hidden_outcome = if drivewipe_core::hidden::sweep_needed(&drive_info, is_firmware) {
        drivewipe_core::hidden::prepare_for_wipe(&mut drive_info, config.remove_hidden_areas)
    } else {
        Default::default()
    };

    for note in &hidden_outcome.notes {
        println!("{} {}", console::style("hidden area:").cyan().bold(), note,);
    }

    if hidden_outcome.has_unremoved_area() {
        eprintln!(
            "{} A hidden area on {} could not be removed. The wipe will not reach \
             those sectors and the result will not be a complete sanitisation.",
            console::style("warning:").yellow().bold(),
            drive_info.path.display(),
        );
    }

    // ── Open the device ─────────────────────────────────────────────────
    #[cfg(target_os = "linux")]
    let mut device_io = drivewipe_core::io::linux::LinuxDeviceIo::open(device_path, true)
        .with_context(|| format!("Failed to open device {device}"))?;

    #[cfg(target_os = "macos")]
    let mut device_io = drivewipe_core::io::macos::MacosDeviceIo::open(device_path, true)
        .with_context(|| format!("Failed to open device {device}"))?;

    #[cfg(target_os = "windows")]
    let mut device_io = drivewipe_core::io::windows::WindowsDeviceIo::open(device_path, true)
        .with_context(|| format!("Failed to open device {device}"))?;

    // ── Build the session ───────────────────────────────────────────────
    let mut session_config = config.clone();
    if let Some(v) = verify_override {
        session_config.auto_verify = v;
    }
    if verify_each_pass {
        session_config.verify_each_pass = true;
    }

    let session = {
        let method_box = find_and_clone_method_by_id(method_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("Internal error: method {method_id} not found"))?;
        WipeSession::new(drive_info.clone(), method_box, session_config)
    };

    // ── Check for resumable state ───────────────────────────────────────
    // Matched on serial, model and capacity together; a drive with no serial
    // is never resumed onto.
    let mut resume_state =
        WipeState::find_for_drive_and_method(config.sessions_dir(), &drive_info, method_id)
            .ok()
            .flatten();

    if let Some(state) = resume_state.take() {
        println!(
            "{} Found an interrupted session {} for this drive (pass {}/{}, {:.1}% written)",
            console::style("resume:").green().bold(),
            state.session_id,
            state.current_pass,
            state.total_passes,
            (state.total_bytes_written as f64 / state.device_capacity.max(1) as f64) * 100.0,
        );
        let resume = force
            || dialoguer::Confirm::new()
                .with_prompt("Resume it? (No starts this wipe from the beginning)")
                .default(true)
                .interact()
                .context("Failed to read resume choice")?;
        if resume {
            resume_state = Some(state);
        } else if let Err(e) = state.cleanup(config.sessions_dir()) {
            eprintln!(
                "{} could not remove the old session state: {e}",
                console::style("warning:").yellow().bold()
            );
        }
    }

    // ── Progress display ────────────────────────────────────────────────
    let progress_display = WipeProgressDisplay::new(drive_info.capacity, pass_count);

    let (progress_tx, progress_rx) = crossbeam_channel::unbounded::<ProgressEvent>();

    // Spawn a thread to consume progress events and update the display.
    let display_handle = {
        let pd = progress_display.clone();
        tokio::task::spawn_blocking(move || {
            while let Ok(event) = progress_rx.recv() {
                pd.update(&event);
            }
        })
    };

    // ── Execute the wipe ────────────────────────────────────────────────
    println!(
        "\n{} Wiping {} with \"{}\" ({} pass(es))...\n",
        console::style("==>").green().bold(),
        drive_info.path.display(),
        method_name,
        pass_count,
    );

    let mut wipe_result = session
        .execute(&mut device_io, &progress_tx, cancel_token, resume_state)
        .await
        .context("Wipe operation failed")?;

    // Record what the hidden-area sweep did on the certificate: whether the
    // wipe covered the whole physical surface is exactly the sort of thing an
    // audit needs stated explicitly.
    hidden_outcome.apply_to(&mut wipe_result);

    // Drop the sender so the display thread terminates.
    drop(progress_tx);
    let _ = display_handle.await;

    // ── Summary ─────────────────────────────────────────────────────────
    progress_display.finish();

    println!();
    print_wipe_summary(&wipe_result);

    // ── JSON report (auto or always) ────────────────────────────────────
    // Every finished attempt is recorded, failures included: an audit needs
    // to see the drive that did not wipe as much as the ones that did.
    // The JSON and the PDF come from one signed report, so the certificate
    // names the signature that the JSON carries.
    let write_json = config.auto_report_json || wipe_result.outcome != WipeOutcome::Cancelled;
    let report = if write_json || report_pdf.is_some() {
        Some(
            JsonReportGenerator::with_local_key()
                .report(&wipe_result)
                .context("Failed to sign the report")?,
        )
    } else {
        None
    };
    if let (true, Some(report)) = (write_json, &report) {
        let report_dir = config.sessions_dir();
        std::fs::create_dir_all(report_dir).context("Failed to create report directory")?;

        let json_path = report_dir.join(format!("{}.json", wipe_result.session_id));
        let report_bytes = report.to_json().context("Failed to generate JSON report")?;

        std::fs::write(&json_path, &report_bytes)
            .with_context(|| format!("Failed to write report to {}", json_path.display()))?;

        println!(
            "{} JSON report saved to {}",
            console::style("report:").blue().bold(),
            json_path.display(),
        );
    }

    // ── PDF report (optional) ───────────────────────────────────────────
    if let (Some(pdf_path), Some(report)) = (report_pdf, &report) {
        generate_pdf_report(report, pdf_path)?;
    }

    // ── Exit code ───────────────────────────────────────────────────────
    match wipe_result.outcome {
        WipeOutcome::Success | WipeOutcome::SuccessWithWarnings => Ok(()),
        WipeOutcome::Cancelled => {
            bail!("Wipe was cancelled by user")
        }
        WipeOutcome::Failed => {
            bail!("Wipe failed -- see warnings above")
        }
        WipeOutcome::Interrupted => {
            bail!("Wipe was interrupted and can be resumed with `drivewipe resume`")
        }
    }
}

// ── Public helpers (used by resume.rs and queue.rs) ─────────────────────────

/// Create an owned `Box<dyn WipeMethod>` for the given method id.
///
/// Uses `WipeMethodRegistry::into_method()` to consume the registry and
/// return the real method object, preserving full functionality including
/// `execute_firmware()` for firmware-backed methods.
pub async fn find_and_clone_method_by_id(
    method_id: &str,
) -> Option<Box<dyn drivewipe_core::wipe::WipeMethod>> {
    let registry = WipeMethodRegistry::new();
    registry.into_method(method_id)
}

// ── Private helpers ─────────────────────────────────────────────────────────

fn print_wipe_summary(result: &WipeResult) {
    let style = match result.outcome {
        WipeOutcome::Success => console::style(format!("{}", result.outcome)).green().bold(),
        WipeOutcome::SuccessWithWarnings => console::style(format!("{}", result.outcome))
            .yellow()
            .bold(),
        _ => console::style(format!("{}", result.outcome)).red().bold(),
    };

    println!("{}", console::style("=== Wipe Summary ===").bold());
    println!("  Session ID : {}", result.session_id);
    println!("  Device     : {}", result.device_path.display());
    println!("  Model      : {}", result.device_model);
    println!("  Serial     : {}", result.device_serial);
    println!("  Capacity   : {}", format_bytes(result.device_capacity));
    println!(
        "  Method     : {} ({})",
        result.method_name, result.method_id
    );
    println!("  Outcome    : {}", style);
    println!("  Passes     : {}", result.passes.len());
    println!("  Duration   : {:.1}s", result.total_duration_secs,);
    println!(
        "  Throughput : {:.1} MiB/s (avg)",
        result.average_throughput_mbps,
    );
    println!(
        "  Written    : {}",
        format_bytes(result.total_bytes_written),
    );

    match result.verification_passed {
        Some(true) => println!(
            "  Verification: {}",
            console::style("PASSED").green().bold()
        ),
        Some(false) => println!("  Verification: {}", console::style("FAILED").red().bold()),
        None => println!("  Verification: not performed"),
    }
    if let Some(ref m) = result.verification_method {
        println!("  Verified by: {m}");
    }
    let level = match result.sanitization_level {
        SanitizationLevel::Purge => console::style(result.sanitization_level.to_string())
            .green()
            .bold(),
        SanitizationLevel::Clear => console::style(result.sanitization_level.to_string()).green(),
        SanitizationLevel::None => console::style(result.sanitization_level.to_string())
            .red()
            .bold(),
    };
    println!("  Level      : {level}");

    if !result.notes.is_empty() {
        println!();
        println!("  Notes:");
        for n in &result.notes {
            println!("    - {n}");
        }
    }

    if !result.warnings.is_empty() {
        println!();
        println!("  Warnings:");
        for w in &result.warnings {
            println!("    {} {}", console::style("!").yellow().bold(), w);
        }
    }
}

#[cfg(feature = "pdf-report")]
fn generate_pdf_report(report: &WipeReport, pdf_path: &str) -> Result<()> {
    use drivewipe_core::report::pdf::PdfReportGenerator;

    let pdf_bytes = PdfReportGenerator
        .certificate(report)
        .context("Failed to generate PDF report")?;
    std::fs::write(pdf_path, &pdf_bytes)
        .with_context(|| format!("Failed to write PDF report to {pdf_path}"))?;
    println!(
        "{} PDF report saved to {pdf_path}",
        console::style("report:").blue().bold(),
    );
    Ok(())
}

#[cfg(not(feature = "pdf-report"))]
fn generate_pdf_report(_report: &WipeReport, _pdf_path: &str) -> Result<()> {
    bail!(
        "PDF report generation is not available. \
         Rebuild with the `pdf-report` feature enabled."
    );
}
