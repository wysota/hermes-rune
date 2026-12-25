//! Encrypted local backup of non-secret UI preferences.
//!
//! Backup files contain only the safe `Preferences` document (never credentials, cookies, tokens
//! or connection headers). The passphrase is used only for this operation and is never written
//! to disk. Payloads are encrypted with AES-256-GCM using a PBKDF2-HMAC-SHA256 key.

use std::num::NonZeroU32;

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::preferences::Preferences;

const FORMAT: &str = "hermes-rune-backup";
const VERSION: u32 = 1;
const ITERATIONS: u32 = 120_000;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;

#[derive(Debug, Serialize, Deserialize)]
struct BackupEnvelope {
    format: String,
    version: u32,
    kdf: String,
    iterations: u32,
    salt: String,
    nonce: String,
    ciphertext: String,
}

/// Encrypt the safe preferences document with `passphrase` and return a JSON envelope.
pub fn encrypt_preferences(prefs: &Preferences, passphrase: &str) -> Result<String, String> {
    validate_passphrase(passphrase)?;
    let plaintext =
        serde_json::to_vec(prefs).map_err(|error| format!("backup encode failed: {error}"))?;
    let random = SystemRandom::new();
    let mut salt = [0u8; SALT_LEN];
    random
        .fill(&mut salt)
        .map_err(|_| "could not generate backup salt".to_owned())?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    random
        .fill(&mut nonce_bytes)
        .map_err(|_| "could not generate backup nonce".to_owned())?;
    let mut key = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(ITERATIONS).expect("iterations"),
        &salt,
        passphrase.as_bytes(),
        &mut key,
    );
    let mut sealed = plaintext;
    let result = (|| -> Result<(), String> {
        let unbound = UnboundKey::new(&aead::AES_256_GCM, &key)
            .map_err(|_| "could not initialize backup cipher".to_owned())?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        key.seal_in_place_append_tag(nonce, Aad::empty(), &mut sealed)
            .map_err(|_| "could not encrypt backup".to_owned())?;
        Ok(())
    })();
    key.fill(0);
    result?;
    let envelope = BackupEnvelope {
        format: FORMAT.to_owned(),
        version: VERSION,
        kdf: "pbkdf2-hmac-sha256".to_owned(),
        iterations: ITERATIONS,
        salt: hermes_protocol::encode_base64(&salt),
        nonce: hermes_protocol::encode_base64(&nonce_bytes),
        ciphertext: hermes_protocol::encode_base64(&sealed),
    };
    serde_json::to_string_pretty(&envelope)
        .map_err(|error| format!("backup envelope failed: {error}"))
}

/// Decrypt and parse a backup envelope produced by [`encrypt_preferences`].
pub fn decrypt_preferences(envelope_text: &str, passphrase: &str) -> Result<Preferences, String> {
    validate_passphrase(passphrase)?;
    let envelope: BackupEnvelope = serde_json::from_str(envelope_text)
        .map_err(|_| "Backup file is not a valid Hermes Rune backup.".to_owned())?;
    if envelope.format != FORMAT || envelope.version != VERSION {
        return Err("Unsupported backup format or version.".to_owned());
    }
    if envelope.kdf != "pbkdf2-hmac-sha256"
        || envelope.iterations == 0
        || envelope.iterations > 2_000_000
    {
        return Err("Unsupported backup key derivation parameters.".to_owned());
    }
    let salt = hermes_protocol::decode_data_url(&envelope.salt)
        .map_err(|_| "Backup salt is corrupted.".to_owned())?;
    let nonce_bytes = hermes_protocol::decode_data_url(&envelope.nonce)
        .map_err(|_| "Backup nonce is corrupted.".to_owned())?;
    if salt.len() != SALT_LEN || nonce_bytes.len() != NONCE_LEN {
        return Err("Backup parameters have the wrong length.".to_owned());
    }
    let mut sealed = hermes_protocol::decode_data_url(&envelope.ciphertext)
        .map_err(|_| "Backup ciphertext is corrupted.".to_owned())?;
    let mut key = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(envelope.iterations).expect("iterations"),
        &salt,
        passphrase.as_bytes(),
        &mut key,
    );
    let nonce_array: [u8; NONCE_LEN] = nonce_bytes
        .try_into()
        .map_err(|_| "Backup nonce is corrupted.".to_owned())?;
    let result = (|| -> Result<Vec<u8>, String> {
        let unbound = UnboundKey::new(&aead::AES_256_GCM, &key)
            .map_err(|_| "could not initialize backup cipher".to_owned())?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_array);
        let plaintext = key
            .open_in_place(nonce, Aad::empty(), &mut sealed)
            .map_err(|_| "Wrong passphrase or corrupted backup.".to_owned())?;
        Ok(plaintext.to_vec())
    })();
    key.fill(0);
    let plaintext = result?;
    serde_json::from_slice(&plaintext)
        .map_err(|_| "Decrypted backup is not valid preferences.".to_owned())
}

/// Re-encrypt an existing backup under a new passphrase with a fresh salt and nonce.
pub fn rewrap_backup(
    envelope_text: &str,
    old_passphrase: &str,
    new_passphrase: &str,
) -> Result<String, String> {
    validate_passphrase(new_passphrase)?;
    let prefs = decrypt_preferences(envelope_text, old_passphrase)?;
    encrypt_preferences(&prefs, new_passphrase)
}

fn validate_passphrase(passphrase: &str) -> Result<(), String> {
    if passphrase.trim().len() < 8 {
        return Err("Backup passphrase must be at least 8 characters.".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_preferences() -> Preferences {
        Preferences {
            active_profile: Some("research".to_owned()),
            locale: "pl".to_owned(),
            compact_keybindings: true,
            keybindings: std::collections::BTreeMap::from([(
                "new_chat".to_owned(),
                "cmd+shift+n".to_owned(),
            )]),
            ..Preferences::default()
        }
    }

    #[test]
    fn encrypted_backup_roundtrips_and_never_contains_plaintext_preferences() {
        let prefs = sample_preferences();
        let envelope = encrypt_preferences(&prefs, "correct horse battery").unwrap();
        assert!(!envelope.contains("research"));
        assert!(!envelope.contains("cmd+shift+n"));
        assert!(!envelope.contains("correct horse"));
        assert!(envelope.contains("\"ciphertext\""));
        let restored = decrypt_preferences(&envelope, "correct horse battery").unwrap();
        assert_eq!(restored.active_profile.as_deref(), Some("research"));
        assert_eq!(restored.locale, "pl");
        assert!(restored.compact_keybindings);
        assert_eq!(restored.keybindings["new_chat"], "cmd+shift+n");
    }

    #[test]
    fn wrong_passphrase_tampering_and_short_passphrase_are_rejected() {
        let prefs = sample_preferences();
        assert!(encrypt_preferences(&prefs, "short").is_err());
        let envelope = encrypt_preferences(&prefs, "correct horse battery").unwrap();
        let wrong = decrypt_preferences(&envelope, "wrong horse battery").unwrap_err();
        assert!(wrong.contains("Wrong passphrase") || wrong.contains("corrupted"));
        let tampered = envelope.replacen("\"version\": 1", "\"version\": 9", 1);
        assert!(decrypt_preferences(&tampered, "correct horse battery").is_err());
        assert!(decrypt_preferences("not json", "correct horse battery").is_err());

        let mut value: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        let cipher = value["ciphertext"].as_str().unwrap().to_owned();
        let mut bytes = cipher.into_bytes();
        let mid = bytes.len() / 2;
        bytes[mid] = if bytes[mid] == b'A' { b'B' } else { b'A' };
        value["ciphertext"] = serde_json::Value::String(String::from_utf8(bytes).unwrap());
        assert!(decrypt_preferences(&value.to_string(), "correct horse battery").is_err());
    }
    #[test]
    fn rewrap_backup_rotates_salt_nonce_and_passphrase() {
        let prefs = sample_preferences();
        let original = encrypt_preferences(&prefs, "correct horse battery").unwrap();
        assert!(rewrap_backup(&original, "wrong pass", "new passphrase").is_err());
        assert!(rewrap_backup(&original, "correct horse battery", "short").is_err());
        let rotated = rewrap_backup(&original, "correct horse battery", "new passphrase").unwrap();
        assert_ne!(original, rotated);
        assert!(decrypt_preferences(&rotated, "correct horse battery").is_err());
        let restored = decrypt_preferences(&rotated, "new passphrase").unwrap();
        assert_eq!(restored, prefs);
        let old_json: serde_json::Value = serde_json::from_str(&original).unwrap();
        let new_json: serde_json::Value = serde_json::from_str(&rotated).unwrap();
        assert_ne!(old_json["salt"], new_json["salt"]);
        assert_ne!(old_json["nonce"], new_json["nonce"]);
    }
}
