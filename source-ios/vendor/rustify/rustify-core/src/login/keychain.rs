use super::SpotifyError;
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use security_framework::passwords::{generic_password, set_generic_password, PasswordOptions};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io;
use zeroize::Zeroizing;

const SERVICE: &str = match crate::user_data::OWN_NAME {
    Some(name) => name,
    None => "com.rustify.Rustify",
};
#[cfg(not(test))]
const ACCOUNT: &str = "session-key-v1";
const AAD: &[u8] = b"rustify-session-keychain-v1";
const KEY_LEN: usize = 32;
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PrivateFile<T> {
    Protected {
        keychain_v1: String,
    },
    #[serde(skip_serializing)]
    Legacy(T),
}

pub(super) fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, SpotifyError> {
    let key = load_key(true)?;
    let mut buffer = Zeroizing::new(serde_json::to_vec(value)?);
    let mut nonce_bytes = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| io::Error::other("failed to generate session nonce"))?;
    let cipher = make_cipher(&key)?;
    cipher
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(AAD),
            &mut *buffer,
        )
        .map_err(|_| io::Error::other("failed to encrypt session"))?;

    let mut payload = Vec::with_capacity(NONCE_LEN + buffer.len());
    payload.extend_from_slice(&nonce_bytes);
    payload.extend_from_slice(&buffer);

    Ok(serde_json::to_vec(&PrivateFile::<T>::Protected {
        keychain_v1: STANDARD.encode(&payload),
    })?)
}

pub(super) fn decode<T: DeserializeOwned>(bytes: Vec<u8>) -> Result<(T, bool), SpotifyError> {
    let bytes = Zeroizing::new(bytes);
    match serde_json::from_slice(&bytes)? {
        PrivateFile::Protected { keychain_v1 } => {
            let mut payload = Zeroizing::new(
                STANDARD
                    .decode(keychain_v1)
                    .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?,
            );
            let min_len = NONCE_LEN + AES_256_GCM.tag_len();
            if payload.len() < min_len {
                return Err(io::Error::from(io::ErrorKind::InvalidData).into());
            }
            let key = load_key(false)?;
            let mut nonce_bytes = [0u8; NONCE_LEN];
            nonce_bytes.copy_from_slice(&payload[..NONCE_LEN]);
            let cipher = make_cipher(&key)?;
            let plaintext = cipher
                .open_in_place(
                    Nonce::assume_unique_for_key(nonce_bytes),
                    Aad::from(AAD),
                    &mut payload[NONCE_LEN..],
                )
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            Ok((serde_json::from_slice(plaintext)?, false))
        }
        PrivateFile::Legacy(value) => Ok((value, true)),
    }
}

fn make_cipher(key: &[u8; KEY_LEN]) -> io::Result<LessSafeKey> {
    let unbound = UnboundKey::new(&AES_256_GCM, key)
        .map_err(|_| io::Error::other("failed to initialize session cipher"))?;
    Ok(LessSafeKey::new(unbound))
}

fn generate_key() -> io::Result<Zeroizing<[u8; KEY_LEN]>> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    SystemRandom::new()
        .fill(&mut *key)
        .map_err(|_| io::Error::other("failed to generate session key"))?;
    Ok(key)
}

fn read_keychain_key(service: &str, account: &str) -> io::Result<Option<Zeroizing<[u8; KEY_LEN]>>> {
    let options = PasswordOptions::new_generic_password(service, account);
    match generic_password(options) {
        Ok(raw) => {
            let raw = Zeroizing::new(raw);
            if raw.len() != KEY_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "macOS Keychain session key has unexpected length",
                ));
            }
            let mut key = Zeroizing::new([0u8; KEY_LEN]);
            key.copy_from_slice(&raw);
            Ok(Some(key))
        }
        Err(err) if err.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        Err(err) => Err(io::Error::other(format!(
            "macOS Keychain read error ({}): {err}",
            err.code()
        ))),
    }
}

fn store_keychain_key(service: &str, account: &str, key: &[u8; KEY_LEN]) -> io::Result<()> {
    set_generic_password(service, account, key).map_err(|err| {
        io::Error::other(format!(
            "macOS Keychain write error ({}): {err}",
            err.code()
        ))
    })
}

#[cfg(not(test))]
fn load_key(create_if_missing: bool) -> io::Result<Zeroizing<[u8; KEY_LEN]>> {
    use std::sync::Mutex;

    static KEY_CACHE: Mutex<Option<Zeroizing<[u8; KEY_LEN]>>> = Mutex::new(None);

    let mut cache = KEY_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(key) = cache.as_ref() {
        return Ok(Zeroizing::new(**key));
    }
    if let Some(key) = read_keychain_key(SERVICE, ACCOUNT)? {
        let out = Zeroizing::new(*key);
        *cache = Some(key);
        return Ok(out);
    }
    if !create_if_missing {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "macOS Keychain session key not found",
        ));
    }
    let key = generate_key()?;
    store_keychain_key(SERVICE, ACCOUNT, &key)?;
    let out = Zeroizing::new(*key);
    *cache = Some(key);
    Ok(out)
}

#[cfg(test)]
thread_local! {
    static TEST_KEY: std::cell::RefCell<Option<Zeroizing<[u8; KEY_LEN]>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn load_key(create_if_missing: bool) -> io::Result<Zeroizing<[u8; KEY_LEN]>> {
    TEST_KEY.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(key) = guard.as_ref() {
            return Ok(Zeroizing::new(**key));
        }
        if !create_if_missing {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "macOS Keychain session key not found",
            ));
        }
        let key = generate_key()?;
        let out = Zeroizing::new(*key);
        *guard = Some(key);
        Ok(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::login::{read_session, rotate_session, write_private, StoredSession};
    use std::{fs, path::Path};

    fn reset_test_key(key: Option<[u8; KEY_LEN]>) {
        TEST_KEY.with(|slot| {
            *slot.borrow_mut() = key.map(Zeroizing::new);
        });
    }

    fn example() -> StoredSession {
        StoredSession {
            access_token: "fake-access-token".into(),
            refresh_token: "fake-refresh-token".into(),
            expires_at_ms: 123,
            scope: Some("streaming".into()),
            username: Some("test-listener".into()),
        }
    }

    fn assert_protected(path: &Path, expected: &StoredSession) {
        let json = fs::read_to_string(path).unwrap();
        assert!(!json.contains(&expected.access_token));
        assert!(!json.contains(&expected.refresh_token));
        assert!(!json.contains("test-listener"));
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 1);
        assert!(value["keychain_v1"].is_string());
        let loaded = read_session(path).unwrap();
        assert_eq!(loaded.access_token, expected.access_token);
        assert_eq!(loaded.refresh_token, expected.refresh_token);
        assert_eq!(loaded.expires_at_ms, expected.expires_at_ms);
        assert_eq!(loaded.scope, expected.scope);
        assert_eq!(loaded.username, expected.username);
        assert_eq!(fs::read_to_string(path).unwrap(), json);
    }

    #[test]
    fn saves_and_reopens_a_protected_session() {
        reset_test_key(None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rustify/session.json");
        write_private(&path, &example()).unwrap();
        assert_protected(&path, &example());
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn migrates_plaintext_once() {
        reset_test_key(None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        fs::write(&path, serde_json::to_vec_pretty(&example()).unwrap()).unwrap();
        assert_eq!(
            read_session(&path).unwrap().refresh_token,
            example().refresh_token
        );
        assert_protected(&path, &example());
    }

    #[test]
    fn failed_migration_preserves_the_original_for_retry() {
        reset_test_key(None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let legacy = serde_json::to_vec(&example()).unwrap();
        fs::write(&path, &legacy).unwrap();
        let tmp = path.with_extension("json.tmp");
        fs::create_dir(&tmp).unwrap();
        assert!(read_session(&path).is_none());
        assert_eq!(fs::read(&path).unwrap(), legacy);
        fs::remove_dir(tmp).unwrap();
        assert!(read_session(&path).is_some());
        assert_protected(&path, &example());
    }

    #[test]
    fn invalid_files_are_never_rewritten_as_new_sessions() {
        reset_test_key(Some([7u8; KEY_LEN]));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let valid = encode(&example()).unwrap();
        let mut parsed: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        let mut raw = STANDARD
            .decode(parsed["keychain_v1"].as_str().unwrap())
            .unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x55;
        parsed["keychain_v1"] = serde_json::Value::String(STANDARD.encode(&raw));
        let tampered = serde_json::to_string(&parsed).unwrap();

        for invalid in [
            r#"{"keychain_v1":"!!!"}"#,
            r#"{"keychain_v1":"YWJj"}"#,
            tampered.as_str(),
            r#"{"access_token":"fake","refresh_token":"","expires_at_ms":0}"#,
            "{",
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(read_session(&path).is_none());
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn rotation_stays_encrypted_and_ignores_stale_replies() {
        reset_test_key(None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let old = example();
        write_private(&path, &old).unwrap();
        let new = StoredSession {
            refresh_token: "rotated-refresh".into(),
            access_token: "rotated-access".into(),
            expires_at_ms: 456,
            ..example()
        };
        rotate_session(
            &path,
            &old.refresh_token,
            &new.refresh_token,
            &new.access_token,
            new.expires_at_ms,
        )
        .unwrap();
        rotate_session(&path, &old.refresh_token, "stale", "stale", 789).unwrap();
        assert_protected(&path, &new);
        fs::remove_file(&path).unwrap();
        rotate_session(&path, &new.refresh_token, "late", "late", 999).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn missing_key_on_decode_does_not_create_key_or_overwrite_file() {
        reset_test_key(Some([1u8; KEY_LEN]));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        write_private(&path, &example()).unwrap();
        let original = fs::read_to_string(&path).unwrap();

        reset_test_key(None);
        assert!(read_session(&path).is_none());
        TEST_KEY.with(|slot| assert!(slot.borrow().is_none()));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn wrong_key_fails_decryption_without_overwriting_file() {
        reset_test_key(Some([2u8; KEY_LEN]));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        write_private(&path, &example()).unwrap();
        let original = fs::read_to_string(&path).unwrap();

        reset_test_key(Some([3u8; KEY_LEN]));
        assert!(read_session(&path).is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn two_encryptions_produce_different_ciphertexts() {
        reset_test_key(Some([9u8; KEY_LEN]));
        let first = encode(&example()).unwrap();
        let second = encode(&example()).unwrap();
        assert_ne!(first, second);
    }

    #[test]
    #[ignore = "touches the real macOS Keychain"]
    fn real_keychain_roundtrip() {
        use security_framework::passwords::delete_generic_password;

        let test_account = "session-key-v1-test";
        let _ = delete_generic_password(SERVICE, test_account);
        assert!(read_keychain_key(SERVICE, test_account).unwrap().is_none());

        let key = generate_key().unwrap();
        store_keychain_key(SERVICE, test_account, &key).unwrap();
        let loaded = read_keychain_key(SERVICE, test_account).unwrap().unwrap();
        assert_eq!(&*loaded, &*key);

        delete_generic_password(SERVICE, test_account).unwrap();
        assert!(read_keychain_key(SERVICE, test_account).unwrap().is_none());
    }
}
