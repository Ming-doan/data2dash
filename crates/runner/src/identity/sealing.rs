use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::sources::{MAX_SEALED_SECRET_BYTES, SEALED_SECRET_VERSION, SealedSecret};
use hpke::{
    Deserializable, Kem as KemTrait, OpModeR, aead::AesGcm256, kdf::HkdfSha256,
    kem::X25519HkdfSha256, single_shot_open,
};
use x25519_dalek::StaticSecret;
use zeroize::Zeroizing;

use crate::secrets::SecretBytes;

pub const HPKE_INFO: &[u8] = data2dash_protocol::sources::HPKE_INFO;

type Kem = X25519HkdfSha256;
type Kdf = HkdfSha256;
type Aead = AesGcm256;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SealedOpenError {
    #[error("unsupported sealed secret version")]
    UnsupportedVersion,
    #[error("invalid sealed secret encoding")]
    InvalidEncoding,
    #[error("sealed secret exceeds maximum allowed size")]
    TooLarge,
    #[error("sealed secret decryption failed")]
    DecryptionFailed,
}

pub(super) fn open_sealed(
    sealing: &StaticSecret,
    envelope: &SealedSecret,
    aad: &[u8],
) -> Result<SecretBytes, SealedOpenError> {
    if envelope.version != SEALED_SECRET_VERSION {
        return Err(SealedOpenError::UnsupportedVersion);
    }
    // Check base64 length upper bound before allocating decoded buffer.
    if envelope.ciphertext.len() > (MAX_SEALED_SECRET_BYTES / 3 + 1) * 4 {
        return Err(SealedOpenError::TooLarge);
    }
    let ciphertext = BASE64_STANDARD
        .decode(&envelope.ciphertext)
        .map_err(|_| SealedOpenError::InvalidEncoding)?;
    if ciphertext.len() > MAX_SEALED_SECRET_BYTES {
        return Err(SealedOpenError::TooLarge);
    }

    let sk_bytes = Zeroizing::new(sealing.to_bytes());
    let sk_recip = <Kem as KemTrait>::PrivateKey::from_bytes(&*sk_bytes)
        .map_err(|_| SealedOpenError::DecryptionFailed)?;
    let enc = <Kem as KemTrait>::EncappedKey::from_bytes(&envelope.enc.0)
        .map_err(|_| SealedOpenError::InvalidEncoding)?;

    let plaintext = single_shot_open::<Aead, Kdf, Kem>(
        &OpModeR::Base,
        &sk_recip,
        &enc,
        HPKE_INFO,
        &ciphertext,
        aad,
    )
    .map_err(|_| SealedOpenError::DecryptionFailed)?;

    Ok(SecretBytes::new(plaintext))
}

#[cfg(test)]
mod tests {
    use data2dash_protocol::{
        identity::Base64,
        sources::{MAX_SEALED_SECRET_BYTES, SealedSecret, secret_aad},
    };
    use hpke::{OpModeS, Serializable, single_shot_seal};
    use uuid::Uuid;
    use zeroize::Zeroizing;

    use super::*;
    use crate::identity::Identity;

    #[test]
    fn opens_rust_sealed_envelope_and_rejects_bad_aad_version_and_truncation() {
        let identity = Identity::new(Zeroizing::new([1; 32]), Zeroizing::new([0x22; 32]));
        let project_id = Uuid::now_v7();
        let kind = "postgres";
        let aad = secret_aad(identity.public(), project_id, kind);
        let pk_recip =
            <Kem as KemTrait>::PublicKey::from_bytes(&identity.public().sealing_key.0).unwrap();

        let (enc, ct) = single_shot_seal::<Aead, Kdf, Kem>(
            &OpModeS::Base,
            &pk_recip,
            HPKE_INFO,
            br#"{"password":"secret-value"}"#,
            &aad,
        )
        .unwrap();

        let envelope = SealedSecret {
            version: 1,
            enc: Base64(enc.to_bytes().into()),
            ciphertext: BASE64_STANDARD.encode(&ct),
        };

        let opened = identity.open_sealed(&envelope, &aad).unwrap();
        assert_eq!(opened.as_bytes(), br#"{"password":"secret-value"}"#);

        // Wrong project / kind AAD rejected (cross-project / cross-connector replay).
        let other_project_aad = secret_aad(identity.public(), Uuid::now_v7(), kind);
        assert_eq!(
            identity
                .open_sealed(&envelope, &other_project_aad)
                .unwrap_err(),
            SealedOpenError::DecryptionFailed
        );
        let other_kind_aad = secret_aad(identity.public(), project_id, "mysql");
        assert_eq!(
            identity
                .open_sealed(&envelope, &other_kind_aad)
                .unwrap_err(),
            SealedOpenError::DecryptionFailed
        );

        // Wrong version rejected.
        let bad_version = SealedSecret {
            version: 2,
            ..envelope.clone()
        };
        assert_eq!(
            identity.open_sealed(&bad_version, &aad).unwrap_err(),
            SealedOpenError::UnsupportedVersion
        );

        // Truncated tag rejected.
        let truncated = SealedSecret {
            ciphertext: BASE64_STANDARD.encode(&ct[..ct.len() - 1]),
            ..envelope
        };
        assert_eq!(
            identity.open_sealed(&truncated, &aad).unwrap_err(),
            SealedOpenError::DecryptionFailed
        );

        // Oversized ciphertext rejected.
        let oversized = SealedSecret {
            version: 1,
            enc: Base64(enc.to_bytes().into()),
            ciphertext: BASE64_STANDARD.encode(vec![0u8; MAX_SEALED_SECRET_BYTES + 1]),
        };
        assert_eq!(
            identity.open_sealed(&oversized, &aad).unwrap_err(),
            SealedOpenError::TooLarge
        );
    }

    #[test]
    fn opens_envelope_sealed_by_typescript_hpke_core() {
        // Fixed vector generated by `@hpke/core 1.10.1` for `sealing = [0x11; 32]`,
        // `signing = [1; 32]`, `project_id = 01900000-0000-7000-8000-000000000001`,
        // `kind = "memory"` and the plaintext below.
        let identity = Identity::new(Zeroizing::new([1; 32]), Zeroizing::new([0x11; 32]));
        assert_eq!(
            identity.public().sealing_key.encode(),
            "e06Qm75//kTEZaIgA31gjuNYl9Me+XLwf3SJLLD3PxM="
        );

        let project_id = Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap();
        let aad = secret_aad(identity.public(), project_id, "memory");
        let envelope = SealedSecret {
            version: 1,
            enc: Base64::decode("ucfnBM4tRx8EYAuz19XTqh0KbU60GavTPDSla1e0ISg=").unwrap(),
            ciphertext: "cC9Xg93iVQmnQMPGZWvK91HW5OqIDmezYEPYFCRyujncpO8TWIvW7ejcN6VEQJLwEhlp0yjGe4wGxi/Mi3ZRlnshzGNH15fbkz/+iy1aD5mxDf73LoCSq+apMUgywd8ASCdmvhvz/bprrs8fEfZcjCiO"
                .to_owned(),
        };

        let opened = identity.open_sealed(&envelope, &aad).unwrap();
        assert_eq!(
            opened.as_bytes(),
            br#"{"secrets":{"password":"interop-password-18"},"destination":{"host":"db.example.com","port":5432}}"#
        );
    }
}
