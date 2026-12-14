//! Server-side storage using cookie's established PrivateJar format and key KDF.
//! The prefix versions the persisted representation; it is not a crypto format.
use crate::Error;
use base64::{engine::general_purpose::URL_SAFE, Engine as _};
use cookie::{Cookie, CookieJar, Key};
use serde::{de::DeserializeOwned, Serialize};
use zeroize::Zeroizing;

const FORMAT: &str = "cookie-private-v1:";

#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    Challenge,
    Credentials,
}

impl Purpose {
    fn name(self) -> &'static str {
        match self {
            Self::Challenge => "apikit-e1-login-challenge-v1",
            Self::Credentials => "apikit-e1-session-credentials-v1",
        }
    }
}

pub(crate) struct Vault(Key);

impl Vault {
    pub fn new(encoded_key: &str) -> Result<Self, Error> {
        // The existing setting remains a URL-safe, padded base64 encoding of
        // 32 random bytes. Key expansion belongs entirely to cookie's HKDF.
        if encoded_key.len() != 44 {
            return Err(Error::InvalidConfiguration);
        }
        let key = Zeroizing::new(
            URL_SAFE
                .decode(encoded_key)
                .map_err(|_| Error::InvalidConfiguration)?,
        );
        if key.len() != 32 {
            return Err(Error::InvalidConfiguration);
        }
        Ok(Self(Key::derive_from(&key)))
    }

    pub fn seal<T: Serialize>(&self, purpose: Purpose, value: &T) -> Result<String, Error> {
        let plaintext =
            Zeroizing::new(serde_json::to_string(value).map_err(|_| Error::Unavailable)?);
        if plaintext.len() > 64 * 1024 {
            return Err(Error::Unavailable);
        }
        let mut jar = CookieJar::new();
        // PrivateJar owns encryption, authentication and nonce generation. The
        // name is authenticated by the library and separates both record kinds.
        jar.private_mut(&self.0)
            .add(Cookie::new(purpose.name(), plaintext.to_string()));
        let encrypted = jar.get(purpose.name()).ok_or(Error::Unavailable)?;
        Ok(format!("{FORMAT}{}", encrypted.value()))
    }

    pub fn open<T: DeserializeOwned>(&self, purpose: Purpose, stored: &str) -> Result<T, Error> {
        if stored.len() > 128 * 1024 {
            return Err(Error::Unauthenticated);
        }
        // Unknown versions, pre-v1 ciphertext and wrong keys fail closed. This
        // operation never rewrites an authoritative refresh outcome or fence.
        let encrypted = stored.strip_prefix(FORMAT).ok_or(Error::Unauthenticated)?;
        let jar = CookieJar::new();
        let decrypted = jar
            .private(&self.0)
            .decrypt(Cookie::new(purpose.name(), encrypted.to_owned()))
            .ok_or(Error::Unauthenticated)?;
        if decrypted.value().len() > 64 * 1024 {
            return Err(Error::Unauthenticated);
        }
        let plaintext = Zeroizing::new(decrypted.value().to_owned());
        serde_json::from_str(&plaintext).map_err(|_| Error::Unauthenticated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn stored_credentials_reject_wrong_key_purpose_version_and_tampering() {
        let vault = Vault::new(&URL_SAFE.encode([7u8; 32])).unwrap();
        let other = Vault::new(&URL_SAFE.encode([8u8; 32])).unwrap();
        let original = json!({"refresh_token": "test-only", "generation": 7});
        let encrypted = vault.seal(Purpose::Credentials, &original).unwrap();
        assert_eq!(
            vault
                .open::<Value>(Purpose::Credentials, &encrypted)
                .unwrap(),
            original
        );
        assert!(!encrypted.contains("test-only"));
        assert!(other
            .open::<Value>(Purpose::Credentials, &encrypted)
            .is_err());
        assert!(vault.open::<Value>(Purpose::Challenge, &encrypted).is_err());
        for invalid in [
            encrypted.replacen(FORMAT, "cookie-private-v2:", 1),
            encrypted.strip_prefix(FORMAT).unwrap().to_owned(),
            format!("{FORMAT}invalid"),
            "gAAAAA-old-fernet-record".to_owned(),
        ] {
            assert!(vault.open::<Value>(Purpose::Credentials, &invalid).is_err());
        }
        let mut tampered = encrypted.into_bytes();
        tampered[FORMAT.len() + 8] = if tampered[FORMAT.len() + 8] == b'A' {
            b'B'
        } else {
            b'A'
        };
        assert!(vault
            .open::<Value>(Purpose::Credentials, &String::from_utf8(tampered).unwrap())
            .is_err());
    }

    #[test]
    fn configured_key_requires_exact_random_key_length() {
        for invalid in [
            String::new(),
            URL_SAFE.encode([7u8; 16]),
            URL_SAFE.encode([7u8; 64]),
        ] {
            assert!(Vault::new(&invalid).is_err());
        }
    }
}
