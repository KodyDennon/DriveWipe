use std::path::PathBuf;

use drivewipe_core::report::ReportGenerator;
use drivewipe_core::report::data::WipeReport;
use drivewipe_core::report::json::JsonReportGenerator;
use drivewipe_core::types::*;

#[test]
fn json_report_roundtrip() {
    let result = make_wipe_result();
    let report = WipeReport::from_result(result.clone());

    let json = report.to_json().unwrap();
    let parsed = WipeReport::from_json(&json).unwrap();

    assert_eq!(parsed.version, "1.2");
    assert!(parsed.signature.is_none());
    assert_eq!(parsed.result.sanitization_level, SanitizationLevel::Clear);
    assert_eq!(parsed.result.session_id, result.session_id);
    assert_eq!(parsed.result.outcome, WipeOutcome::Success);
    assert_eq!(parsed.result.method_id, "zero");
    assert_eq!(parsed.result.passes.len(), 1);
}

#[test]
fn json_generator_produces_valid_json() {
    let result = make_wipe_result();
    let generator = JsonReportGenerator::default();
    let bytes = generator.generate(&result).unwrap();
    let json_str = std::str::from_utf8(&bytes).unwrap();

    // Should be valid JSON.
    let _: serde_json::Value = serde_json::from_str(json_str).unwrap();
}

#[test]
fn json_generator_file_extension() {
    let generator = JsonReportGenerator::default();
    assert_eq!(generator.file_extension(), "json");
}

#[test]
fn report_contains_all_fields() {
    let result = make_wipe_result();
    let generator = JsonReportGenerator::default();
    let bytes = generator.generate(&result).unwrap();
    let json_str = std::str::from_utf8(&bytes).unwrap();

    // Check for expected fields in the JSON output.
    assert!(json_str.contains("session_id"));
    assert!(json_str.contains("device_path"));
    assert!(json_str.contains("method_id"));
    assert!(json_str.contains("outcome"));
    assert!(json_str.contains("passes"));
    assert!(json_str.contains("total_bytes_written"));
    assert!(json_str.contains("version"));
    assert!(json_str.contains("generated_at"));
}

// ── Signatures ──────────────────────────────────────────────────────────────

use drivewipe_core::report::signing::{self, Verification};

fn test_key(byte: u8) -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[byte; 32])
}

fn signed_json(key: ed25519_dalek::SigningKey) -> String {
    let bytes = JsonReportGenerator::with_key(key)
        .generate(&make_wipe_result())
        .unwrap();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn signed_report_verifies_after_a_round_trip_through_the_file_format() {
    let key = test_key(7);
    let expected_id = signing::key_id(&key.verifying_key());
    match WipeReport::verify_json(&signed_json(key)) {
        Verification::Valid { key_id, .. } => assert_eq!(key_id, expected_id),
        other => panic!("expected a valid signature, got {other:?}"),
    }
}

#[test]
fn any_edit_breaks_the_signature() {
    let json = signed_json(test_key(7));
    for (from, to) in [
        ("\"outcome\": \"success\"", "\"outcome\": \"failed\""),
        ("\"method_id\": \"zero\"", "\"method_id\": \"dod-short\""),
        (
            "\"sanitization_level\": \"clear\"",
            "\"sanitization_level\": \"purge\"",
        ),
    ] {
        assert!(json.contains(from), "fixture lacks {from}");
        assert!(
            matches!(
                WipeReport::verify_json(&json.replace(from, to)),
                Verification::Invalid(_)
            ),
            "editing {from} went unnoticed"
        );
    }
}

#[test]
fn re_signing_with_another_key_changes_the_key_id() {
    // A forger can re-sign an edited report, but only with their own key,
    // which is why verifiers check the key ID against one they trust.
    let mut report = WipeReport::from_json(&signed_json(test_key(7))).unwrap();
    report.result.sanitization_level = SanitizationLevel::Purge;
    report.sign(&test_key(9)).unwrap();
    let Verification::Valid { key_id, .. } = report.verify() else {
        panic!("re-signed report should verify against its own key");
    };
    assert_ne!(key_id, signing::key_id(&test_key(7).verifying_key()));
}

#[test]
fn unsigned_report_is_reported_as_unsigned() {
    let report = WipeReport::from_result(make_wipe_result());
    assert_eq!(report.verify(), Verification::Unsigned);
    assert_eq!(
        WipeReport::verify_json(&report.to_json().unwrap()),
        Verification::Unsigned
    );
}

#[test]
fn any_measured_value_survives_the_file_format() {
    // Signatures cover numbers as written. serde_json's default float parsing
    // is best-effort and returned some throughputs one bit off, which broke
    // genuine signatures on real wipes; float_roundtrip makes it exact.
    use rand::RngExt;
    let mut rng = rand::rng();
    for _ in 0..500 {
        let mut result = make_wipe_result();
        result.total_duration_secs = rng.random::<f64>() * 1e5;
        result.average_throughput_mbps = rng.random::<f64>() * 3e3;
        result.passes[0].duration_secs = f64::from_bits(rng.random::<u64>() >> 2);
        result.passes[0].throughput_mbps = rng.random::<f64>() / 7.0;
        let json = String::from_utf8(
            JsonReportGenerator::with_key(test_key(7))
                .generate(&result)
                .unwrap(),
        )
        .unwrap();
        assert!(
            matches!(WipeReport::verify_json(&json), Verification::Valid { .. }),
            "a genuine report failed to verify:\n{json}"
        );
    }
}

#[test]
fn a_report_from_a_newer_version_still_verifies() {
    // A later DriveWipe may add fields. The signature covers the document as
    // written, so an older verifier that does not know a field still checks
    // it, and still notices if it is edited. Signing here uses only the
    // published canonical form and the Ed25519 library, as a third-party
    // verifier would.
    use ed25519_dalek::Signer;

    let mut doc: serde_json::Value = serde_json::from_str(
        &WipeReport::from_result(make_wipe_result())
            .to_json()
            .unwrap(),
    )
    .unwrap();
    doc["result"]["asset_tag"] = serde_json::json!("A-1001");
    let key = test_key(5);
    let public = key.verifying_key();
    let payload = signing::canonical_bytes(&doc).unwrap();
    doc["signature"] = serde_json::json!({
        "algorithm": "ed25519",
        "public_key": hex::encode(public.as_bytes()),
        "key_id": signing::key_id(&public),
        "signature": hex::encode(key.sign(&payload).to_bytes()),
    });
    let json = serde_json::to_string_pretty(&doc).unwrap();
    assert!(matches!(
        WipeReport::verify_json(&json),
        Verification::Valid { .. }
    ));
    assert!(matches!(
        WipeReport::verify_json(&json.replace("A-1001", "A-1002")),
        Verification::Invalid(_)
    ));
}

#[test]
fn signing_key_file_round_trips_and_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("report-signing.key");
    let created = signing::load_or_create_key(&path).unwrap();
    let loaded = signing::load_or_create_key(&path).unwrap();
    assert_eq!(created.to_bytes(), loaded.to_bytes());
    assert!(signing::write_key(&path, &test_key(1)).is_err());
    std::fs::write(dir.path().join("bad.key"), "not a key").unwrap();
    assert!(signing::load_key(&dir.path().join("bad.key")).is_err());
}

#[test]
fn report_with_warnings() {
    let mut result = make_wipe_result();
    result.outcome = WipeOutcome::SuccessWithWarnings;
    result.warnings = vec!["SSD detected".to_string(), "USB bridge".to_string()];

    let report = WipeReport::from_result(result);
    let json = report.to_json().unwrap();
    let parsed = WipeReport::from_json(&json).unwrap();

    assert_eq!(parsed.result.outcome, WipeOutcome::SuccessWithWarnings);
    assert_eq!(parsed.result.warnings.len(), 2);
}

#[test]
fn report_with_operator() {
    let mut result = make_wipe_result();
    result.operator = Some("Jane Doe".to_string());

    let report = WipeReport::from_result(result);
    let json = report.to_json().unwrap();
    let parsed = WipeReport::from_json(&json).unwrap();

    assert_eq!(parsed.result.operator.as_deref(), Some("Jane Doe"));
}

// ── Helper ──────────────────────────────────────────────────────────

fn make_wipe_result() -> WipeResult {
    WipeResult {
        session_id: uuid::Uuid::new_v4(),
        device_path: PathBuf::from("/dev/sda"),
        device_serial: "SER-001".to_string(),
        device_model: "Test Model".to_string(),
        device_capacity: 1_000_000_000,
        method_id: "zero".to_string(),
        method_name: "Zero Fill".to_string(),
        outcome: WipeOutcome::Success,
        passes: vec![PassResult {
            pass_number: 1,
            pattern_name: "ZeroFill".to_string(),
            bytes_written: 1_000_000_000,
            duration_secs: 10.0,
            throughput_mbps: 95.37,
            verified: false,
            verification_passed: None,
        }],
        total_bytes_written: 1_000_000_000,
        total_duration_secs: 10.0,
        average_throughput_mbps: 95.37,
        verification_passed: None,
        started_at: chrono::Utc::now(),
        completed_at: chrono::Utc::now(),
        hostname: "testhost".to_string(),
        operator: None,
        warnings: vec![],
        errors: vec![],
        sanitization_level: drivewipe_core::types::SanitizationLevel::Clear,
        verification_method: Some(
            "Full read-back of the final pass against its pattern".to_string(),
        ),
        notes: vec![],
        tool_version: "test".to_string(),
        device_type: Some(drivewipe_core::types::DriveType::Hdd),
    }
}
