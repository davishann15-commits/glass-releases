use super::SpotifyError;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use zeroize::{Zeroize, Zeroizing};

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PrivateFile<T> {
    Protected {
        dpapi_v1: String,
    },
    #[serde(skip_serializing)]
    Legacy(T),
}

pub(super) fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, SpotifyError> {
    let plaintext = Zeroizing::new(serde_json::to_vec(value)?);
    let encrypted = transform(&plaintext, Operation::Protect)?;
    Ok(serde_json::to_vec(&PrivateFile::<T>::Protected {
        dpapi_v1: STANDARD.encode(&encrypted),
    })?)
}

pub(super) fn decode<T: DeserializeOwned>(bytes: Vec<u8>) -> Result<(T, bool), SpotifyError> {
    let bytes = Zeroizing::new(bytes);
    match serde_json::from_slice(&bytes)? {
        PrivateFile::Protected { dpapi_v1 } => {
            let encrypted = STANDARD
                .decode(dpapi_v1)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            let plaintext = transform(&encrypted, Operation::Unprotect)?;
            Ok((serde_json::from_slice(&plaintext)?, false))
        }
        PrivateFile::Legacy(value) => Ok((value, true)),
    }
}

enum Operation {
    Protect,
    Unprotect,
}

fn transform(data: &[u8], operation: Operation) -> io::Result<Zeroizing<Vec<u8>>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data
            .len()
            .try_into()
            .map_err(|_| io::ErrorKind::InvalidInput)?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        match operation {
            Operation::Protect => CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            ),
            Operation::Unprotect => CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            ),
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if output.pbData.is_null() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = Zeroizing::new(bytes.to_vec());
        bytes.zeroize();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::login::{read_session, rotate_session, write_private, StoredSession};
    use std::{fs, path::Path};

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
        assert!(value["dpapi_v1"].is_string());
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
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rustify/session.json");
        write_private(&path, &example()).unwrap();
        assert_protected(&path, &example());
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn migrates_plaintext_once() {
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
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        for invalid in [
            r#"{"dpapi_v1":"!!!"}"#,
            r#"{"dpapi_v1":"YWJj"}"#,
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
}
