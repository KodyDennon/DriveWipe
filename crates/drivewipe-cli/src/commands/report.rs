use anyhow::{Context, Result, bail};

use drivewipe_core::config::DriveWipeConfig;
use drivewipe_core::report::data::WipeReport;

/// Execute `drivewipe report`.
pub async fn run(
    _config: &DriveWipeConfig,
    input: &str,
    format: &str,
    output: Option<&str>,
) -> Result<()> {
    // ── Load the input JSON report ──────────────────────────────────────
    let json_contents = std::fs::read_to_string(input)
        .with_context(|| format!("Failed to read input report: {input}"))?;

    let report = WipeReport::from_json(&json_contents)
        .with_context(|| format!("Failed to parse report JSON from {input}"))?;

    match format {
        "json" => {
            // Pretty-print the JSON.
            let pretty = report
                .to_json()
                .context("Failed to serialise report as JSON")?;

            if let Some(out_path) = output {
                std::fs::write(out_path, &pretty)
                    .with_context(|| format!("Failed to write JSON to {out_path}"))?;
                println!(
                    "{} JSON report written to {out_path}",
                    console::style("report:").blue().bold(),
                );
            } else {
                println!("{pretty}");
            }
        }
        "pdf" => {
            generate_pdf(&report, &json_contents, output)?;
        }
        other => {
            bail!("Unknown report format: {other}. Supported: json, pdf");
        }
    }

    Ok(())
}

#[cfg(feature = "pdf-report")]
fn generate_pdf(report: &WipeReport, json: &str, output: Option<&str>) -> Result<()> {
    use drivewipe_core::report::pdf::PdfReportGenerator;
    use drivewipe_core::report::signing::Verification;

    // A certificate printed from an edited report would lend the edit the
    // signature's authority.
    if let Verification::Invalid(reason) = WipeReport::verify_json(json) {
        bail!("Refusing to make a certificate from a report that fails verification: {reason}");
    }

    let out_path = output.unwrap_or("report.pdf");

    let pdf_bytes = PdfReportGenerator
        .certificate(report)
        .context("Failed to generate PDF report")?;

    std::fs::write(out_path, &pdf_bytes)
        .with_context(|| format!("Failed to write PDF to {out_path}"))?;

    println!(
        "{} PDF report written to {out_path}",
        console::style("report:").blue().bold(),
    );
    Ok(())
}

#[cfg(not(feature = "pdf-report"))]
fn generate_pdf(_report: &WipeReport, _json: &str, _output: Option<&str>) -> Result<()> {
    bail!(
        "PDF report generation is not available. \
         Rebuild with the `pdf-report` feature enabled."
    );
}

/// Execute `drivewipe verify-report`.
pub fn verify(input: &str, trusted_keys: &[String]) -> Result<()> {
    use drivewipe_core::report::signing::Verification;

    let json = std::fs::read_to_string(input)
        .with_context(|| format!("Failed to read report: {input}"))?;
    let report = WipeReport::from_json(&json)
        .with_context(|| format!("Failed to parse report JSON from {input}"))?;

    match WipeReport::verify_json(&json) {
        Verification::Valid { key_id, public_key } => {
            let trusted = trusted_keys.is_empty()
                || trusted_keys.iter().any(|k| {
                    let k = k.trim().to_ascii_lowercase();
                    k == key_id || k == public_key
                });
            if !trusted {
                bail!(
                    "{input} has a valid signature, but by key {key_id}, which is not one of \
                     the trusted keys given"
                );
            }
            println!(
                "{} {input} is signed by key {key_id} and has not been modified since.",
                console::style("valid:").green().bold(),
            );
            println!("  Public key: {public_key}");
            if trusted_keys.is_empty() {
                println!(
                    "  Check that this key ID belongs to whoever should have produced the \
                     report, or pass --trusted-key to require it."
                );
            }
            println!(
                "  Device {} (serial {}), {} on {}: {}, level {}",
                report.result.device_model,
                report.result.device_serial,
                report.result.method_name,
                report.result.completed_at.format("%Y-%m-%d %H:%M UTC"),
                report.result.outcome,
                report.result.sanitization_level,
            );
            Ok(())
        }
        Verification::Unsigned => bail!(
            "{input} is not signed, so it cannot be checked (report format {}; signatures \
             start at format 1.2)",
            report.version
        ),
        Verification::Invalid(reason) => bail!("{input} failed signature verification: {reason}"),
    }
}

/// Execute `drivewipe signing-key`.
pub fn show_signing_key() -> Result<()> {
    use drivewipe_core::report::signing;

    let from_env = std::env::var_os(signing::KEY_ENV);
    let key = signing::local_key().context("Failed to load or create the signing key")?;
    let public = key.verifying_key();
    println!("Key ID:     {}", signing::key_id(&public));
    println!("Public key: {}", hex::encode(public.as_bytes()));
    match from_env {
        Some(path) => println!(
            "Key file:   {} (from {})",
            std::path::Path::new(&path).display(),
            signing::KEY_ENV
        ),
        None => println!("Key file:   {}", signing::default_key_path().display()),
    }
    println!(
        "\nGive the key ID or public key to whoever checks your reports; they pass it to \
         `drivewipe verify-report --trusted-key`. Keep the key file private."
    );
    Ok(())
}
