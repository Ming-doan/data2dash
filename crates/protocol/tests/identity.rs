//! What a runner signs. The fixed values keep the form, which later runners and the web app rely
//! on. `docs/pairing.md` shows them.

use data2dash_protocol::{
    identity::{
        BadSignature, Base64, Context, InvalidPairingCode, Login, Pairing, PairingCode, PublicKeys,
    },
    version::Versions,
};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use uuid::Uuid;

const NONCE: Base64<32> = Base64([9; 32]);
const VERSIONS: Versions = Versions { min: 1, max: 1 };
const HERE: Context = Context {
    platform: "https://data.example.com",
    versions: VERSIONS,
    nonce: &NONCE,
};

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn code() -> PairingCode {
    PairingCode::parse("7Q2M-0XKD-93TB").unwrap()
}

/// Every context that differs in one thing.
fn elsewhere() -> [Context<'static>; 4] {
    const OTHER: Base64<32> = Base64([8; 32]);
    let newer = Versions { min: 1, max: 2 };
    let older = Versions { min: 0, max: 1 };
    [
        Context {
            platform: "https://evil.example.com",
            ..HERE
        },
        Context {
            versions: newer,
            ..HERE
        },
        Context {
            versions: older,
            ..HERE
        },
        Context {
            nonce: &OTHER,
            ..HERE
        },
    ]
}

/// The message with one field changed, as somebody on the way could do it.
fn changed<T: serde::Serialize + serde::de::DeserializeOwned>(
    message: &T,
    pointer: &str,
    value: Value,
) -> T {
    let mut json = serde_json::to_value(message).unwrap();
    *json.pointer_mut(pointer).unwrap() = value;
    serde_json::from_value(json).unwrap()
}

#[test]
fn a_login_is_good_for_one_connection_to_one_platform() {
    let [runner, instance] = [Uuid::now_v7(), Uuid::now_v7()];
    let public = Base64(key(1).verifying_key().to_bytes());
    let login = Login::sign(&key(1), HERE, runner, instance);

    assert_eq!(login.verify(&public, HERE), Ok(()));
    for context in elsewhere() {
        assert_eq!(login.verify(&public, context), Err(BadSignature));
    }
    for field in ["/runner_id", "/instance_id"] {
        let changed = changed(&login, field, json!(Uuid::now_v7()));
        assert_eq!(changed.verify(&public, HERE), Err(BadSignature), "{field}");
    }
    let stranger = Base64(key(2).verifying_key().to_bytes());
    assert_eq!(login.verify(&stranger, HERE), Err(BadSignature));
}

#[test]
fn a_pairing_covers_every_field() {
    let keys = PublicKeys::sign(&key(1), [3; 32]);
    let pairing = Pairing::sign(&key(1), HERE, code(), keys, Uuid::now_v7());
    let others = PublicKeys::sign(&key(2), [4; 32]);

    assert_eq!(pairing.verify(HERE), Ok(()));
    for context in elsewhere() {
        assert_eq!(pairing.verify(context), Err(BadSignature));
    }
    for (field, value) in [
        ("/code", json!("7Q2M-0XKD-93TC")),
        ("/instance_id", json!(Uuid::now_v7())),
        ("/keys", json!(others)),
        ("/keys/signing_key", json!(others.signing_key)),
        ("/keys/sealing_key", json!(others.sealing_key)),
        (
            "/keys/sealing_key_signature",
            json!(others.sealing_key_signature),
        ),
    ] {
        let changed = changed(&pairing, field, value);
        assert_eq!(changed.verify(HERE), Err(BadSignature), "{field}");
    }
}

#[test]
fn the_sealing_key_cannot_be_swapped_alone() {
    let keys = PublicKeys::sign(&key(1), [3; 32]);
    let evil = PublicKeys::sign(&key(2), [4; 32]);

    assert_eq!(keys.verify(), Ok(()));
    let swapped = PublicKeys {
        sealing_key: evil.sealing_key,
        ..keys
    };
    assert_eq!(swapped.verify(), Err(BadSignature));
    let with_its_signature = PublicKeys {
        signing_key: keys.signing_key,
        ..evil
    };
    assert_eq!(with_its_signature.verify(), Err(BadSignature));
    // Whoever swaps both changes the fingerprint.
    assert_eq!(evil.verify(), Ok(()));
    assert_ne!(evil.fingerprint(), keys.fingerprint());
    assert_ne!(swapped.fingerprint(), keys.fingerprint());
}

/// With a public key of small order, a loose check accepts this signature for many messages.
#[test]
fn a_weak_key_signs_nothing() {
    let mut identity_point = [0; 32];
    identity_point[0] = 1;
    let mut signature = [0; 64];
    signature[0] = 1;
    let weak = PublicKeys {
        signing_key: Base64(identity_point),
        sealing_key: Base64([3; 32]),
        sealing_key_signature: Base64(signature),
    };

    assert_eq!(weak.verify(), Err(BadSignature));
}

#[test]
fn the_signed_form_never_changes() {
    let keys = PublicKeys::sign(&key(1), [3; 32]);
    let id = |last: u8| Uuid::from_bytes([1, 144, 0, 0, 0, 0, 112, 0, 128, 0, 0, 0, 0, 0, 0, last]);
    let login = Login::sign(&key(1), HERE, id(1), id(2));
    let pairing = Pairing::sign(&key(1), HERE, code(), keys, id(2));
    let signature = |message: Value| message["signature"].as_str().unwrap().to_owned();

    assert_eq!(keys.fingerprint(), "XHF0-WNXX-FWTN-QMRG-4Q6N");
    assert_eq!(
        keys.sealing_key_signature.encode(),
        "xroSkg+7I0fuE2YWVjIeMplDylxB+hqH7VMSKjM2YLVxQT7/wX+cQSvai2O3QTGkwipxsT+0wKdv0BohsfSZBw=="
    );
    assert_eq!(
        signature(json!(login)),
        "qOUE+5UEyvsSZLB/FyZIsda/WSFWQZfZPBhOdKXfvlOpCGBvXLUSUBgsj7L+NA1NgnFECK4FcajWKi45jr+DAA=="
    );
    assert_eq!(
        signature(json!(pairing)),
        "WaSEKapjteOoynCdIhtpRUAdEL4jPSgGbWPtSmwobKMMIYNWGMLV+HNTqeN+Fy297UeZ9kBY3Mg9HQxnczqfBw=="
    );
}

#[test]
fn a_code_is_read_as_people_type_it() {
    assert_eq!(code().to_string(), "7Q2M-0XKD-93TB");
    for typed in ["7q2m0xkd93tb", " 7Q2M 0XKD 93TB\n", "7Q2M-OXKD-93TB"] {
        assert_eq!(PairingCode::parse(typed), Ok(code()), "{typed:?}");
    }
    assert_eq!(
        PairingCode::parse("1111-1111-1111"),
        PairingCode::parse("iIlL-1111-1111")
    );
    for wrong in ["", "7Q2M-0XKD-93T", "7Q2M-0XKD-93TB-1", "7Q2M-0XKD-93TU"] {
        assert_eq!(PairingCode::parse(wrong), Err(InvalidPairingCode));
    }
}

#[test]
fn every_symbol_of_a_code_is_random_and_none_is_shown_by_debug() {
    let codes = (0..=u8::MAX).map(|byte| PairingCode::from_random([byte; 12]).to_string());
    let mut symbols: Vec<_> = codes.map(|code| code.chars().next().unwrap()).collect();
    symbols.sort_unstable();
    let counts: Vec<_> = symbols.chunk_by(|a, b| a == b).map(<[char]>::len).collect();

    assert_eq!(counts, [8; 32]);
    assert_eq!(format!("{:?}", code()), "PairingCode");
    assert_ne!(code().hash(), PairingCode::from_random([0; 12]).hash());
}
