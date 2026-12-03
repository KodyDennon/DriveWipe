//! `verify-report`, `signing-key` and `report --format pdf` against signed
//! reports, through the real binary.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use drivewipe_core::report::ReportGenerator;
use drivewipe_core::report::json::JsonReportGenerator;
use drivewipe_core::report::signing;
use drivewipe_core::types::*;
use predicates::prelude::*;

fn result() -> WipeResult {
    WipeResult {
        session_id: uuid::Uuid::new_v4(),
        device_path: PathBuf::from("/dev/sdz"),
        device_serial: "SER-CLI-1".to_string(),
        device_model: "Test Disk".to_string(),
        device_capacity: 1 << 30,
        method_id: "zero".to_string(),
        method_name: "Zero Fill".to_string(),
        outcome: WipeOutcome::Success,
        passes: vec![],
        total_bytes_written: 1 << 30,
        total_duration_secs: 1.0,
        average_throughput_mbps: 1.0,
        verification_passed: Some(true),
        started_at: chrono::Utc::now(),
        completed_at: chrono::Utc::now(),
        hostname: "host".to_string(),
        operator: None,
        warnings: vec![],
        errors: vec![],
        sanitization_level: SanitizationLevel::Clear,
        verification_method: None,
        notes: vec![],
        tool_version: "test".to_string(),
        device_type: Some(DriveType::Hdd),
    }
}

/// Write a key file with a fixed seed and return the key ID it signs as.
fn key_file(dir: &Path, byte: u8) -> (PathBuf, String) {
    let path = dir.join(format!("key-{byte}"));
    std::fs::write(&path, hex_seed(byte)).unwrap();
    let key = signing::load_key(&path).unwrap();
    let id = signing::key_id(&key.verifying_key());
    (path, id)
}

fn hex_seed(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

/// A report signed with the key at `key_path`, written to `dir/report.json`.
fn signed_report(dir: &Path, key_path: &Path) -> PathBuf {
    let key = signing::load_key(key_path).unwrap();
    let bytes = JsonReportGenerator::with_key(key)
        .generate(&result())
        .unwrap();
    let path = dir.join("report.json");
    std::fs::write(&path, bytes).unwrap();
    path
}

fn drivewipe(home: &Path) -> Command {
    let mut cmd = Command::cargo_bin("drivewipe").unwrap();
    // Keep the per-install key out of the real user profile.
    cmd.env("HOME", home)
        .env("LOCALAPPDATA", home)
        .env("XDG_DATA_HOME", home)
        .env_remove(signing::KEY_ENV);
    cmd
}

#[test]
fn a_signed_report_verifies_and_names_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let (key, id) = key_file(dir.path(), 3);
    let report = signed_report(dir.path(), &key);
    drivewipe(dir.path())
        .args(["verify-report", "-i"])
        .arg(&report)
        .assert()
        .success()
        .stdout(predicate::str::contains(&id));
}

#[test]
fn trusted_key_accepts_the_signer_and_rejects_anyone_else() {
    let dir = tempfile::tempdir().unwrap();
    let (key, id) = key_file(dir.path(), 3);
    let (_, other_id) = key_file(dir.path(), 4);
    let report = signed_report(dir.path(), &key);
    drivewipe(dir.path())
        .args(["verify-report", "--trusted-key", &id, "-i"])
        .arg(&report)
        .assert()
        .success();
    drivewipe(dir.path())
        .args(["verify-report", "--trusted-key", &other_id, "-i"])
        .arg(&report)
        .assert()
        .failure()
        .stderr(predicate::str::contains("not one of the trusted keys"));
}

#[test]
fn an_edited_report_fails_and_gets_no_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let (key, _) = key_file(dir.path(), 3);
    let report = signed_report(dir.path(), &key);
    let json = std::fs::read_to_string(&report).unwrap();
    let edited = json.replace("\"outcome\": \"success\"", "\"outcome\": \"failed\"");
    assert_ne!(json, edited, "fixture lacks the outcome field");
    std::fs::write(&report, edited).unwrap();

    drivewipe(dir.path())
        .args(["verify-report", "-i"])
        .arg(&report)
        .assert()
        .failure()
        .stderr(predicate::str::contains("modified after signing"));

    let pdf = dir.path().join("cert.pdf");
    drivewipe(dir.path())
        .args(["report", "--format", "pdf", "-i"])
        .arg(&report)
        .arg("-o")
        .arg(&pdf)
        .assert()
        .failure()
        .stderr(predicate::str::contains("fails verification"));
    assert!(
        !pdf.exists(),
        "a certificate was written for an edited report"
    );
}

#[test]
fn an_unsigned_report_is_not_passed_as_verified() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.json");
    std::fs::write(
        &path,
        JsonReportGenerator::default().generate(&result()).unwrap(),
    )
    .unwrap();
    drivewipe(dir.path())
        .args(["verify-report", "-i"])
        .arg(&path)
        .assert()
        .failure()
        .stderr(predicate::str::contains("not signed"));
}

#[test]
fn signing_key_reports_the_key_named_by_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let (key, id) = key_file(dir.path(), 5);
    drivewipe(dir.path())
        .env(signing::KEY_ENV, &key)
        .arg("signing-key")
        .assert()
        .success()
        .stdout(predicate::str::contains(&id));
}
