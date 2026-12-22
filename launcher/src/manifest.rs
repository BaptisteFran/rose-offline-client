use std::collections::HashSet;

use anyhow::{anyhow, ensure, Context, Result};
use ring::signature::{Ed25519KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

pub const MANIFEST_FILE: &str = "manifest.json";
pub const MAX_MANIFEST_BYTES: u64 = 128 * 1024;
pub const MAX_NOTES_BYTES: usize = 8 * 1024;
pub const MAX_ARTIFACT_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const MAX_PACKS: usize = 128;
pub const SCHEMA_VERSION: u32 = 1;

const SIGNATURE_DOMAIN: &[u8] = b"rose-desktop-update-v1\0";
const MAX_LABEL_BYTES: usize = 64;
const MAX_VERSION_BYTES: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub channel: String,
    pub platform: String,
    pub version: String,
    pub revision: u64,
    pub executable: Artifact,
    pub packs: Vec<Artifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl Manifest {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == SCHEMA_VERSION,
            "unsupported manifest schema version"
        );
        ensure!(self.revision >= 1, "manifest revision must be positive");
        validate_channel(&self.channel)?;
        ensure!(
            safe_label(&self.platform, MAX_LABEL_BYTES, b"-_."),
            "invalid manifest platform"
        );
        ensure!(
            safe_label(&self.version, MAX_VERSION_BYTES, b"-_.+"),
            "invalid manifest version"
        );
        ensure!(
            (1..=MAX_PACKS).contains(&self.packs.len()),
            "manifest must contain 1 to {MAX_PACKS} packs"
        );

        let mut hashes = HashSet::with_capacity(1 + self.packs.len());
        for artifact in std::iter::once(&self.executable).chain(&self.packs) {
            ensure!(
                (1..=MAX_ARTIFACT_BYTES).contains(&artifact.size),
                "invalid artifact size"
            );
            ensure!(
                decode_lower_hex::<32>(&artifact.sha256).is_some(),
                "artifact SHA-256 must be 64 lowercase hex digits"
            );
            ensure!(
                hashes.insert(artifact.sha256.as_str()),
                "duplicate artifact hash"
            );
        }
        if let Some(notes) = &self.notes {
            validate_notes(notes)?;
        }
        Ok(())
    }
}

pub fn validate_notes(notes: &str) -> Result<()> {
    ensure!(
        notes.len() <= MAX_NOTES_BYTES,
        "release notes exceed {MAX_NOTES_BYTES} bytes"
    );
    ensure!(!notes.trim().is_empty(), "release notes must not be empty");
    ensure!(
        !notes
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')),
        "release notes contain disallowed control characters"
    );
    Ok(())
}

pub fn validate_channel(channel: &str) -> Result<()> {
    ensure!(
        safe_label(channel, MAX_LABEL_BYTES, b"-_."),
        "invalid update channel"
    );
    Ok(())
}

fn safe_label(label: &str, max_bytes: usize, punctuation: &[u8]) -> bool {
    let bytes = label.as_bytes();
    (1..=max_bytes).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && !label.contains("..")
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || punctuation.contains(byte))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Debug)]
pub struct VerifiedManifest {
    pub manifest: Manifest,
    bytes: Vec<u8>,
}

impl VerifiedManifest {
    /// Original signed envelope, for saving and re-verifying without reserialization.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

pub fn verify_manifest(bytes: Vec<u8>, public_key: &[u8; 32]) -> Result<VerifiedManifest> {
    ensure_manifest_size(&bytes)?;
    let envelope: Envelope = serde_json::from_slice(&bytes).context("parsing manifest envelope")?;
    let signature = decode_lower_hex::<64>(&envelope.signature)
        .context("manifest signature must be 128 lowercase hex digits")?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&signature_message(&envelope.payload), &signature)
        .map_err(|_| anyhow!("manifest signature verification failed"))?;

    let manifest: Manifest = serde_json::from_str(&envelope.payload)
        .context("parsing authenticated manifest payload")?;
    manifest
        .validate()
        .context("validating authenticated manifest")?;
    Ok(VerifiedManifest { manifest, bytes })
}

pub fn sign_manifest(manifest: &Manifest, signing_key: &Ed25519KeyPair) -> Result<Vec<u8>> {
    manifest.validate()?;
    let payload = serde_json::to_string(manifest).context("serializing manifest payload")?;
    let signature = signing_key.sign(&signature_message(&payload));
    let bytes = serde_json::to_vec(&Envelope {
        payload,
        signature: hex_encode(signature.as_ref()),
    })
    .context("serializing manifest envelope")?;
    ensure_manifest_size(&bytes)?;
    Ok(bytes)
}

fn ensure_manifest_size(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() as u64 <= MAX_MANIFEST_BYTES,
        "manifest exceeds {MAX_MANIFEST_BYTES} bytes"
    );
    Ok(())
}

fn signature_message(payload: &str) -> Vec<u8> {
    let mut message = Vec::with_capacity(SIGNATURE_DOMAIN.len() + payload.len());
    message.extend_from_slice(SIGNATURE_DOMAIN);
    message.extend_from_slice(payload.as_bytes());
    message
}

pub fn parse_public_key(hex: &str) -> Result<[u8; 32]> {
    decode_lower_hex(hex.trim()).context("public key must be 64 lowercase hex digits")
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(2 * bytes.len());
    for &byte in bytes {
        hex.push(char::from(HEX[usize::from(byte >> 4)]));
        hex.push(char::from(HEX[usize::from(byte & 0xf)]));
    }
    hex
}

fn decode_lower_hex<const N: usize>(hex: &str) -> Option<[u8; N]> {
    if hex.len() != 2 * N {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        *byte = (hex_nibble(pair[0])? << 4) | hex_nibble(pair[1])?;
    }
    Some(bytes)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

pub fn native_platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use ring::signature::KeyPair;

    use super::*;

    fn sample() -> Manifest {
        Manifest {
            schema_version: SCHEMA_VERSION,
            channel: "stable".into(),
            platform: native_platform(),
            version: "1.2.3-rc.1+build.2".into(),
            revision: 1,
            executable: Artifact {
                sha256: "ab".repeat(32),
                size: 7,
            },
            packs: vec![Artifact {
                sha256: "cd".repeat(32),
                size: MAX_ARTIFACT_BYTES,
            }],
            notes: None,
        }
    }

    fn public_key(key: &Ed25519KeyPair) -> &[u8; 32] {
        key.public_key().as_ref().try_into().unwrap()
    }

    fn signed_payload(payload: String, key: &Ed25519KeyPair) -> Vec<u8> {
        let signature = key.sign(&signature_message(&payload));
        serde_json::to_vec_pretty(&Envelope {
            payload,
            signature: hex_encode(signature.as_ref()),
        })
        .unwrap()
    }

    #[test]
    fn signs_and_verifies_without_reserializing_the_payload() {
        let mut manifest = sample();
        manifest.notes = Some("New café area\r\n\t- Fixed an issue".into());
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let public_hex = format!("{}\n", hex_encode(public_key(&key)));
        let public = parse_public_key(&public_hex).unwrap();
        let pretty_payload = serde_json::to_string_pretty(&manifest).unwrap();
        for bytes in [
            sign_manifest(&manifest, &key).unwrap(),
            signed_payload(pretty_payload, &key),
        ] {
            let verified = verify_manifest(bytes.clone(), &public).unwrap();
            assert_eq!(verified.bytes(), bytes.as_slice());
            assert_eq!(verified.manifest, manifest);
        }
    }

    #[test]
    fn legacy_manifest_without_notes_keeps_its_payload_bytes() {
        let payload = concat!(
            r#"{"schema_version":1,"channel":"stable","platform":"linux-x86_64","#,
            r#""version":"1.0.0","revision":1,"executable":{"#,
            r#""sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","size":7},"#,
            r#""packs":[{"sha256":"abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789","size":8}]}"#,
        );
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let bytes = signed_payload(payload.to_owned(), &key);
        let verified = verify_manifest(bytes, public_key(&key)).unwrap();
        assert_eq!(verified.manifest.notes, None);
        assert_eq!(serde_json::to_string(&verified.manifest).unwrap(), payload);
    }

    #[test]
    fn rejects_tampered_release_notes() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let mut manifest = sample();
        manifest.notes = Some("Original release notes".into());
        let bytes = sign_manifest(&manifest, &key).unwrap();
        let mut envelope: Envelope = serde_json::from_slice(&bytes).unwrap();
        envelope.payload = envelope
            .payload
            .replace("Original release notes", "Changed release notes");
        let error =
            verify_manifest(serde_json::to_vec(&envelope).unwrap(), public_key(&key)).unwrap_err();
        assert_eq!(error.to_string(), "manifest signature verification failed");
    }

    #[test]
    fn rejects_wrong_key_and_modified_signature() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let other = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
        let bytes = sign_manifest(&sample(), &key).unwrap();
        assert!(verify_manifest(bytes.clone(), public_key(&other)).is_err());

        let mut envelope: Envelope = serde_json::from_slice(&bytes).unwrap();
        let changed = if envelope.signature.starts_with('0') {
            "1"
        } else {
            "0"
        };
        envelope.signature.replace_range(..1, changed);
        let error =
            verify_manifest(serde_json::to_vec(&envelope).unwrap(), public_key(&key)).unwrap_err();
        assert_eq!(error.to_string(), "manifest signature verification failed");
    }

    #[test]
    fn verifies_before_parsing_even_when_payload_is_invalid_json() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let bytes = sign_manifest(&sample(), &key).unwrap();
        let mut envelope: Envelope = serde_json::from_slice(&bytes).unwrap();
        let same_manifest = format!("{} ", envelope.payload);
        for changed in [same_manifest, "not JSON".into()] {
            envelope.payload = changed;
            let error = verify_manifest(serde_json::to_vec(&envelope).unwrap(), public_key(&key))
                .unwrap_err();
            assert_eq!(error.to_string(), "manifest signature verification failed");
        }
    }

    #[test]
    fn rejects_signed_unsafe_fields() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let changes: &[fn(&mut Manifest)] = &[
            |m| m.schema_version += 1,
            |m| m.revision = 0,
            |m| m.channel = "../stable".into(),
            |m| m.platform = r"windows\x86_64".into(),
            |m| m.version = "résumé".into(),
            |m| m.version = "a".repeat(MAX_VERSION_BYTES + 1),
            |m| m.executable.size = 0,
            |m| m.packs[0].size = MAX_ARTIFACT_BYTES + 1,
            |m| m.executable.sha256.make_ascii_uppercase(),
            |m| m.packs[0].sha256 = "f".repeat(63),
            |m| m.packs[0].sha256 = m.executable.sha256.clone(),
            |m| m.packs.clear(),
            |m| m.packs.resize(MAX_PACKS + 1, m.executable.clone()),
            |m| m.notes = Some(String::new()),
            |m| m.notes = Some(" \t\r\n\u{2003}".into()),
            |m| m.notes = Some("Before\u{001b}after".into()),
            |m| m.notes = Some("Before\u{0085}after".into()),
            |m| m.notes = Some("é".repeat(MAX_NOTES_BYTES / 2) + "x"),
        ];
        for change in changes {
            let mut manifest = sample();
            change(&mut manifest);
            assert!(sign_manifest(&manifest, &key).is_err());
            let payload = serde_json::to_string(&manifest).unwrap();
            let error =
                verify_manifest(signed_payload(payload, &key), public_key(&key)).unwrap_err();
            assert_eq!(error.to_string(), "validating authenticated manifest");
        }
    }

    #[test]
    fn rejects_unknown_fields_and_oversized_envelopes() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let public = public_key(&key);
        let bytes = sign_manifest(&sample(), &key).unwrap();
        let mut envelope: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        envelope["extra"] = true.into();
        assert!(verify_manifest(serde_json::to_vec(&envelope).unwrap(), public).is_err());

        let mut manifest = serde_json::to_value(sample()).unwrap();
        manifest["extra"] = true.into();
        assert!(verify_manifest(signed_payload(manifest.to_string(), &key), public).is_err());
        let mut manifest = serde_json::to_value(sample()).unwrap();
        manifest["executable"]["extra"] = true.into();
        assert!(verify_manifest(signed_payload(manifest.to_string(), &key), public).is_err());

        let error =
            verify_manifest(vec![b' '; MAX_MANIFEST_BYTES as usize + 1], public).unwrap_err();
        assert!(error.to_string().contains("manifest exceeds"));
    }
}
