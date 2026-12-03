use ed25519_dalek::SigningKey;

use super::ReportGenerator;
use super::data::WipeReport;
use super::signing;
use crate::error::Result;
use crate::types::WipeResult;

/// Writes a [`WipeReport`] as JSON, signed when a key is configured.
#[derive(Default)]
pub struct JsonReportGenerator {
    key: Option<SigningKey>,
}

impl JsonReportGenerator {
    /// Sign with `key`.
    pub fn with_key(key: SigningKey) -> Self {
        Self { key: Some(key) }
    }

    /// Sign with this installation's key (created on first use), or the key
    /// named by `DRIVEWIPE_SIGNING_KEY`. If no key can be loaded the report
    /// is still written, unsigned, and the reason is logged: losing the
    /// record of a wipe would be worse than an unsigned one.
    pub fn with_local_key() -> Self {
        match signing::local_key() {
            Ok(key) => Self::with_key(key),
            Err(e) => {
                log::warn!("Report will be unsigned: no signing key available ({e})");
                Self::default()
            }
        }
    }

    /// Build the report, signed if this generator has a key.
    pub fn report(&self, result: &WipeResult) -> Result<WipeReport> {
        let mut report = WipeReport::from_result(result.clone());
        if let Some(key) = &self.key {
            report.sign(key)?;
        }
        Ok(report)
    }
}

impl ReportGenerator for JsonReportGenerator {
    fn generate(&self, result: &WipeResult) -> Result<Vec<u8>> {
        Ok(self.report(result)?.to_json()?.into_bytes())
    }

    fn file_extension(&self) -> &str {
        "json"
    }
}
