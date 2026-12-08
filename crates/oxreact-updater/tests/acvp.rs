// SPDX-License-Identifier: MIT
//! Official NIST ACVP FIPS 204 ML-DSA-65 Known-Answer Tests.

use ml_dsa::{
    EncodedSignature, EncodedVerifyingKey, ExpandedSigningKey, ExpandedSigningKeyBytes, MlDsa65,
    Signature, VerifyingKey,
};
use oxreact_updater::SecretKey;
use serde::Deserialize;

#[derive(Deserialize)]
struct AcvpFixture {
    #[serde(rename = "keyGen")]
    key_gen: KeyGenVector,
    #[serde(rename = "sigGenExternalPure")]
    sig_gen: SigGenVector,
    #[serde(rename = "sigVerValidExternalPure")]
    sig_ver_valid: SigVerVector,
    #[serde(rename = "sigVerInvalid")]
    sig_ver_invalid: SigVerVector,
}

#[derive(Deserialize)]
struct KeyGenVector {
    seed: String,
    pk: String,
}

#[derive(Deserialize)]
struct SigGenVector {
    sk: String,
    message: String,
    context: String,
    signature: String,
}

#[derive(Deserialize)]
struct SigVerVector {
    pk: String,
    message: String,
    context: String,
    signature: String,
}

fn decode_hex(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0);
    let mut out = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().as_chunks::<2>().0 {
        let hi = (chunk[0] as char).to_digit(16).unwrap() as u8;
        let lo = (chunk[1] as char).to_digit(16).unwrap() as u8;
        out.push((hi << 4) | lo);
    }
    out
}

fn load_fixture() -> AcvpFixture {
    let raw = include_str!("fixtures/acvp_ml_dsa_65.json");
    serde_json::from_str(raw).expect("valid ACVP ML-DSA-65 fixture JSON")
}

#[test]
fn nist_acvp_ml_dsa_65_keygen_matches_fips_204() {
    let fixture = load_fixture();
    let seed: [u8; 32] = decode_hex(&fixture.key_gen.seed)
        .try_into()
        .expect("32-byte seed");
    let expected_pk = decode_hex(&fixture.key_gen.pk);

    let secret = SecretKey::from_seed(seed);
    let derived_pk = secret.public_key();
    assert_eq!(derived_pk.as_bytes(), expected_pk.as_slice());
}

#[test]
fn nist_acvp_ml_dsa_65_deterministic_sign_with_context_matches_fips_204() {
    let fixture = load_fixture();
    let sk_bytes = decode_hex(&fixture.sig_gen.sk);
    let message = decode_hex(&fixture.sig_gen.message);
    let context = decode_hex(&fixture.sig_gen.context);
    let expected_sig = decode_hex(&fixture.sig_gen.signature);

    let expanded: ExpandedSigningKeyBytes<MlDsa65> = sk_bytes
        .as_slice()
        .try_into()
        .expect("expanded ML-DSA-65 secret key length");
    #[allow(deprecated)]
    let sk = ExpandedSigningKey::<MlDsa65>::from_expanded(&expanded);
    let sig = sk
        .sign_deterministic(&message, &context)
        .expect("deterministic signing succeeds");
    assert_eq!(sig.encode().as_slice(), expected_sig.as_slice());
}

#[test]
fn nist_acvp_ml_dsa_65_verify_valid_and_invalid_vectors() {
    let fixture = load_fixture();

    let pk_bytes = decode_hex(&fixture.sig_ver_valid.pk);
    let msg = decode_hex(&fixture.sig_ver_valid.message);
    let ctx = decode_hex(&fixture.sig_ver_valid.context);
    let sig_bytes = decode_hex(&fixture.sig_ver_valid.signature);

    let enc_vk: EncodedVerifyingKey<MlDsa65> = pk_bytes.as_slice().try_into().unwrap();
    let vk = VerifyingKey::<MlDsa65>::decode(&enc_vk);
    let enc_sig: EncodedSignature<MlDsa65> = sig_bytes.as_slice().try_into().unwrap();
    let sig = Signature::<MlDsa65>::decode(&enc_sig).expect("valid signature decoding");
    assert!(
        vk.verify_with_context(&msg, &ctx, &sig),
        "valid NIST ACVP ML-DSA-65 signature must verify"
    );

    // Tampered context must fail verification.
    let mut bad_ctx = ctx.clone();
    bad_ctx[0] ^= 0x01;
    assert!(
        !vk.verify_with_context(&msg, &bad_ctx, &sig),
        "modified context must fail verification"
    );

    // Invalid ACVP test vector must fail either decode or verification.
    let inv_pk = decode_hex(&fixture.sig_ver_invalid.pk);
    let inv_msg = decode_hex(&fixture.sig_ver_invalid.message);
    let inv_ctx = decode_hex(&fixture.sig_ver_invalid.context);
    let inv_sig = decode_hex(&fixture.sig_ver_invalid.signature);
    let inv_enc_vk: EncodedVerifyingKey<MlDsa65> = inv_pk.as_slice().try_into().unwrap();
    let inv_vk = VerifyingKey::<MlDsa65>::decode(&inv_enc_vk);
    if let Ok(enc_sig) = EncodedSignature::<MlDsa65>::try_from(inv_sig.as_slice())
        && let Some(decoded_sig) = Signature::<MlDsa65>::decode(&enc_sig)
    {
        assert!(
            !inv_vk.verify_with_context(&inv_msg, &inv_ctx, &decoded_sig),
            "invalid NIST ACVP ML-DSA-65 signature must be rejected"
        );
    }
}
