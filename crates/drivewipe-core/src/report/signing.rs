//! Ed25519 signatures on wipe reports.
//!
//! A report is signed over its canonical form: the report document with its
//! `signature` field removed, object keys sorted and no whitespace (the shape
//! of RFC 8785 canonical JSON). Verification works on the document as written,
//! not on this version's reading of it, so a report carrying fields this
//! version does not know still verifies. The signature, the signer's public key
//! and a short key ID travel inside the report, so a report can be checked
//! anywhere with `drivewipe verify-report`, and checked against a specific
//! organisation's key with `--trusted-key`.
//!
//! Every installation signs with its own key, created on first use and kept
//! in the user's local data directory. An organisation that wants every
//! machine to sign with one key points `DRIVEWIPE_SIGNING_KEY` at a shared key
//! file. A signature proves the report has not been edited since it was
//! signed, and which key signed it; whether that key is trusted is the
//! verifier's decision.

use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{DriveWipeError, Result};

/// The only algorithm DriveWipe signs with.
pub const ALGORITHM: &str = "ed25519";

/// Environment variable naming a signing key file to use instead of this
/// installation's own key.
pub const KEY_ENV: &str = "DRIVEWIPE_SIGNING_KEY";

/// The signature block embedded in a signed report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportSignature {
    pub algorithm: String,
    /// The signer's Ed25519 public key, hex-encoded.
    pub public_key: String,
    /// First 16 hex digits of SHA-256 of the public key.
    pub key_id: String,
    /// The Ed25519 signature over the canonical report, hex-encoded.
    pub signature: String,
}

/// The outcome of checking a report's signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verification {
    /// The signature is valid for the embedded public key.
    Valid { key_id: String, public_key: String },
    /// The report carries no signature.
    Unsigned,
    /// The signature is present but does not match the report.
    Invalid(String),
}

/// Short, stable identifier for a public key.
pub fn key_id(key: &VerifyingKey) -> String {
    hex::encode(&Sha256::digest(key.as_bytes())[..8])
}

/// Where this installation keeps its signing key.
pub fn default_key_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("drivewipe")
        .join("report-signing.key")
}

/// The key reports are signed with: `$DRIVEWIPE_SIGNING_KEY` if set, else
/// this installation's own key, created on first use.
pub fn local_key() -> Result<SigningKey> {
    match std::env::var_os(KEY_ENV) {
        Some(path) => load_key(Path::new(&path)),
        None => load_or_create_key(&default_key_path()),
    }
}

/// Read a key file: the 32-byte Ed25519 seed as 64 hex digits.
pub fn load_key(path: &Path) -> Result<SigningKey> {
    let text = std::fs::read_to_string(path).map_err(|e| DriveWipeError::Io {
        path: path.to_path_buf(),
        source: e,
    })?;
    let seed = hex::decode(text.trim())
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .ok_or_else(|| {
            DriveWipeError::ReportError(format!(
                "{} is not a DriveWipe signing key (expected 64 hex digits)",
                path.display()
            ))
        })?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Read the key at `path`, creating a new random key there if none exists.
pub fn load_or_create_key(path: &Path) -> Result<SigningKey> {
    if path.exists() {
        return load_key(path);
    }
    use rand::RngExt;
    let seed: [u8; 32] = rand::rng().random();
    let key = SigningKey::from_bytes(&seed);
    write_key(path, &key)?;
    Ok(key)
}

/// Write a key file readable only by its owner.
pub fn write_key(path: &Path, key: &SigningKey) -> Result<()> {
    let io_err = |e| DriveWipeError::Io {
        path: path.to_path_buf(),
        source: e,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io_err)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(io_err)?;
    use std::io::Write;
    file.write_all(hex::encode(key.to_bytes()).as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .map_err(io_err)
}

/// The bytes a signature covers: `doc` with object keys sorted by their UTF-8
/// bytes and no whitespace. Numbers keep serde_json's shortest round-trip
/// form, and `float_roundtrip` parsing gives the same value back.
pub fn canonical_bytes(doc: &Value) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    write_canonical(doc, &mut out)?;
    Ok(out)
}

fn write_canonical(v: &Value, out: &mut Vec<u8>) -> Result<()> {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push(b'{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key)?;
                out.push(b':');
                write_canonical(&map[key], out)?;
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(item, out)?;
            }
            out.push(b']');
        }
        scalar => serde_json::to_writer(&mut *out, scalar)?,
    }
    Ok(())
}

/// Check the signature embedded in a report document.
pub fn verify_document(mut doc: Value) -> Verification {
    let Some(fields) = doc.as_object_mut() else {
        return Verification::Invalid("the report is not a JSON object".into());
    };
    let sig = match fields.remove("signature") {
        None | Some(Value::Null) => return Verification::Unsigned,
        Some(sig) => sig,
    };
    let sig: ReportSignature = match serde_json::from_value(sig) {
        Ok(sig) => sig,
        Err(e) => return Verification::Invalid(format!("malformed signature block: {e}")),
    };
    match canonical_bytes(&doc) {
        Ok(payload) => verify(&sig, &payload),
        Err(e) => Verification::Invalid(format!("the report could not be canonicalized: {e}")),
    }
}

/// Sign `payload` and describe the signature.
pub(crate) fn sign(key: &SigningKey, payload: &[u8]) -> ReportSignature {
    let verifying = key.verifying_key();
    ReportSignature {
        algorithm: ALGORITHM.to_string(),
        public_key: hex::encode(verifying.as_bytes()),
        key_id: key_id(&verifying),
        signature: hex::encode(key.sign(payload).to_bytes()),
    }
}

/// Check `sig` over `payload`.
fn verify(sig: &ReportSignature, payload: &[u8]) -> Verification {
    if sig.algorithm != ALGORITHM {
        return Verification::Invalid(format!("unsupported algorithm {:?}", sig.algorithm));
    }
    let Some(public) = hex::decode(&sig.public_key)
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .and_then(|b| VerifyingKey::from_bytes(&b).ok())
    else {
        return Verification::Invalid("malformed public key".into());
    };
    let Some(signature) = hex::decode(&sig.signature)
        .ok()
        .and_then(|b| <[u8; 64]>::try_from(b).ok())
        .map(|b| Signature::from_bytes(&b))
    else {
        return Verification::Invalid("malformed signature".into());
    };
    if key_id(&public) != sig.key_id {
        return Verification::Invalid("key ID does not match the public key".into());
    }
    match public.verify(payload, &signature) {
        Ok(()) => Verification::Valid {
            key_id: sig.key_id.clone(),
            public_key: sig.public_key.clone(),
        },
        Err(_) => Verification::Invalid(
            "the signature does not match the report: it was modified after signing".into(),
        ),
    }
}
