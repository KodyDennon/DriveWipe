use chrono::{DateTime, Utc};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};

use super::signing::{self, ReportSignature, Verification};
use crate::error::Result;
use crate::types::WipeResult;

/// Extended report data wrapping WipeResult with additional metadata
/// suitable for archival and certificate generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WipeReport {
    pub version: String,
    pub generated_at: DateTime<Utc>,
    pub result: WipeResult,
    /// Ed25519 signature over the rest of the report (absent when unsigned).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<ReportSignature>,
}

impl WipeReport {
    pub fn from_result(result: WipeResult) -> Self {
        Self {
            // 1.1 adds sanitization_level, verification_method, notes,
            // tool_version and device_type to the result; 1.2 adds the
            // signature.
            version: "1.2".to_string(),
            generated_at: Utc::now(),
            result,
            signature: None,
        }
    }

    pub fn to_json(&self) -> Result<String> {
        let json = serde_json::to_string_pretty(self)?;
        Ok(json)
    }

    pub fn from_json(json: &str) -> Result<Self> {
        let report: Self = serde_json::from_str(json)?;
        Ok(report)
    }

    /// Sign the report, replacing any earlier signature.
    pub fn sign(&mut self, key: &SigningKey) -> Result<()> {
        self.signature = None;
        let payload = signing::canonical_bytes(&serde_json::to_value(&*self)?)?;
        self.signature = Some(signing::sign(key, &payload));
        Ok(())
    }

    /// Check a report file's signature. `json` is the file's text: the check
    /// covers the document as written, including any fields this version of
    /// DriveWipe does not know, so use this rather than [`Self::verify`] for
    /// a report read from disk.
    pub fn verify_json(json: &str) -> Verification {
        match serde_json::from_str::<serde_json::Value>(json) {
            Ok(doc) => signing::verify_document(doc),
            Err(e) => Verification::Invalid(format!("the report is not valid JSON: {e}")),
        }
    }

    /// Check the signature of a report built in memory.
    pub fn verify(&self) -> Verification {
        match serde_json::to_value(self) {
            Ok(doc) => signing::verify_document(doc),
            Err(e) => Verification::Invalid(format!("the report could not be encoded: {e}")),
        }
    }
}
