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
use sha2::{Digest, Sha256};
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

/// Computes a server-authenticated MAC binding a refresh token to `(runner_id, project_id, kind)`
/// without storing any Google token in PostgreSQL.
pub fn compute_refresh_binding(
    client_secret: &str,
    runner_id: Uuid,
    project_id: Uuid,
    kind: &str,
    refresh_token: &str,
) -> String {
    let mut msg = Vec::with_capacity(64 + kind.len() + refresh_token.len());
    for part in [
        b"data2dash-oauth-refresh-binding-v1".as_slice(),
        runner_id.as_bytes(),
        project_id.as_bytes(),
        kind.as_bytes(),
        refresh_token.as_bytes(),
    ] {
        msg.extend_from_slice(&(part.len() as u32).to_be_bytes());
        msg.extend_from_slice(part);
    }
    let tag = hmac_sha256(client_secret.as_bytes(), &msg);
    BASE64_STANDARD.encode(tag)
}

/// Constant-time verification that `binding` was issued for `(runner_id, project_id, kind, refresh_token)`.
pub fn verify_refresh_binding(
    client_secret: &str,
    runner_id: Uuid,
    project_id: Uuid,
    kind: &str,
    refresh_token: &str,
    binding: &str,
) -> bool {
    let Ok(provided) = BASE64_STANDARD.decode(binding) else {
        return false;
    };
    let expected =
        compute_refresh_binding(client_secret, runner_id, project_id, kind, refresh_token);
    let Ok(expected_bytes) = BASE64_STANDARD.decode(expected) else {
        return false;
    };
    if provided.len() != expected_bytes.len() {
        return false;
    }
    let diff = provided
        .iter()
        .zip(expected_bytes.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    diff == 0
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut padded_key = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        padded_key[..32].copy_from_slice(&hashed);
    } else {
        padded_key[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= padded_key[i];
        opad[i] ^= padded_key[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_binding_binds_runner_project_kind_and_token() {
        let runner_a = Uuid::from_u128(1);
        let runner_b = Uuid::from_u128(2);
        let project_a = Uuid::from_u128(10);
        let project_b = Uuid::from_u128(20);

        let tag = compute_refresh_binding(
            "secret-xyz",
            runner_a,
            project_a,
            "google_sheets",
            "refresh-token-1",
        );
        assert!(verify_refresh_binding(
            "secret-xyz",
            runner_a,
            project_a,
            "google_sheets",
            "refresh-token-1",
            &tag
        ));
        assert!(!verify_refresh_binding(
            "secret-xyz",
            runner_b,
            project_a,
            "google_sheets",
            "refresh-token-1",
            &tag
        ));
        assert!(!verify_refresh_binding(
            "secret-xyz",
            runner_a,
            project_b,
            "google_sheets",
            "refresh-token-1",
            &tag
        ));
        assert!(!verify_refresh_binding(
            "secret-xyz",
            runner_a,
            project_a,
            "google_sheets",
            "refresh-token-other",
            &tag
        ));
        assert!(!verify_refresh_binding(
            "secret-xyz",
            runner_a,
            project_a,
            "google_sheets",
            "refresh-token-1",
            ""
        ));
    }
}
