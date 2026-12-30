//! HPKE-seals OAuth tokens for a runner so the server can hand the encrypted envelope back and
//! immediately drop the plaintext tokens.

use axum::http::StatusCode;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    identity::Base64,
    sources::{
        HPKE_INFO, MAX_SEALED_SECRET_BYTES, SEALED_SECRET_VERSION, SealedSecret, secret_aad,
    },
};
use hpke::{
    Deserializable, Kem as KemTrait, OpModeS, Serializable, aead::AesGcm256, kdf::HkdfSha256,
    kem::X25519HkdfSha256, single_shot_seal,
};
use serde_json::json;
use uuid::Uuid;

use crate::error::ApiError;

type Kem = X25519HkdfSha256;
type Kdf = HkdfSha256;
type Aead = AesGcm256;

pub fn seal_oauth_token(
    sealing_key: &[u8],
    signing_key: &[u8],
    project_id: Uuid,
    kind: &str,
    token_json: &str,
) -> Result<SealedSecret, ApiError> {
    let signing: [u8; 32] = signing_key
        .try_into()
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;
    let sealing: [u8; 32] = sealing_key
        .try_into()
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;
    let keys = data2dash_protocol::identity::PublicKeys {
        signing_key: Base64(signing),
        sealing_key: Base64(sealing),
        sealing_key_signature: Base64([0; 64]),
    };
    let aad = secret_aad(&keys, project_id, kind);
    let pk_recip = <Kem as KemTrait>::PublicKey::from_bytes(&sealing)
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;
    let plaintext = json!({
        "secrets": { "oauth_token": token_json },
        "destination": {},
    })
    .to_string();
    let (enc, ct) = single_shot_seal::<Aead, Kdf, Kem>(
        &OpModeS::Base,
        &pk_recip,
        HPKE_INFO,
        plaintext.as_bytes(),
        &aad,
    )
    .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;
    if ct.len() > MAX_SEALED_SECRET_BYTES {
        return Err(ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR));
    }
    Ok(SealedSecret {
        version: SEALED_SECRET_VERSION,
        enc: Base64(enc.to_bytes().into()),
        ciphertext: BASE64_STANDARD.encode(ct),
    })
}
