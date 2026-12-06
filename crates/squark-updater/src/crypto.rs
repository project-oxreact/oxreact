// SPDX-License-Identifier: MIT
//! Post-quantum ML-DSA-65 (FIPS 204) signing, verification, and streaming SHA-256 hashing.

use std::{
    fmt,
    io::{self, Read},
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ml_dsa::{
    EncodedSignature, EncodedVerifyingKey, Keypair as _, MlDsa65, Seed, SigningKey, VerifyingKey,
};
use semver::Version;
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

use crate::{Target, UpdaterError};

/// Prefix tag for encoded ML-DSA-65 public keys (`ml-dsa-65:<base64>`).
pub const PUBLIC_KEY_PREFIX: &str = "ml-dsa-65:";

/// Prefix tag for encoded ML-DSA-65 secret seeds (`ml-dsa-65-seed:<base64>`).
pub const SECRET_SEED_PREFIX: &str = "ml-dsa-65-seed:";

/// Prefix tag for encoded ML-DSA-65 signatures (`ml-dsa-65:<base64>`).
pub const SIGNATURE_PREFIX: &str = "ml-dsa-65:";

/// Domain-separation context string passed to FIPS 204 ML-DSA.Sign / ML-DSA.Verify.
pub const SIGNING_CONTEXT: &[u8] = b"strange-quark-updater-v1";

/// Length of an ML-DSA-65 secret seed in bytes (FIPS 204 Table 1).
pub const SEED_LEN: usize = 32;

/// Length of an encoded ML-DSA-65 public (verifying) key in bytes (FIPS 204 Table 2).
pub const PUBLIC_KEY_LEN: usize = 1952;

/// Length of an encoded ML-DSA-65 signature in bytes (FIPS 204 Table 2).
pub const SIGNATURE_LEN: usize = 3309;

/// Canonical domain-separated payload covered by an update signature.
///
/// Binding the app identifier, target triple, full SemVer version, exact byte
/// size, and SHA-256 digest prevents cross-app, cross-platform, and
/// cross-version artifact substitution while allowing bounded streaming
/// verification of large release files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedPayload {
    pub app: String,
    pub target: Target,
    pub version: Version,
    pub size: u64,
    pub sha256: [u8; 32],
}

impl SignedPayload {
    /// Deterministic byte encoding signed under [`SIGNING_CONTEXT`].
    pub fn canonical_bytes(&self) -> Vec<u8> {
        format!(
            "strange-quark-updater-v1\napp={}\ntarget={}\nversion={}\nsize={}\nsha256={}\n",
            self.app,
            self.target.as_str(),
            self.version,
            self.size,
            encode_sha256_hex(&self.sha256),
        )
        .into_bytes()
    }
}

/// ML-DSA-65 private signing seed, wiped from memory on drop.
#[derive(Clone)]
pub struct SecretKey {
    seed: Zeroizing<[u8; SEED_LEN]>,
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(<redacted ml-dsa-65 seed>)")
    }
}

impl SecretKey {
    /// Generate a fresh ML-DSA-65 signing seed from the operating system CSPRNG.
    pub fn generate() -> Result<Self, UpdaterError> {
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        getrandom::fill(seed.as_mut())
            .map_err(|error| UpdaterError::Config(format!("OS randomness unavailable: {error}")))?;
        Ok(Self { seed })
    }

    /// Construct a signing key directly from a 32-byte FIPS 204 seed.
    pub fn from_seed(seed: [u8; SEED_LEN]) -> Self {
        Self {
            seed: Zeroizing::new(seed),
        }
    }

    /// Parse a prefixed secret key string (`ml-dsa-65-seed:<base64>`).
    pub fn parse(encoded: &str) -> Result<Self, UpdaterError> {
        let trimmed = encoded.trim();
        let raw_b64 = trimmed.strip_prefix(SECRET_SEED_PREFIX).ok_or_else(|| {
            UpdaterError::Config(format!(
                "private key must start with {SECRET_SEED_PREFIX:?}"
            ))
        })?;
        let decoded = Zeroizing::new(BASE64.decode(raw_b64).map_err(|error| {
            UpdaterError::Config(format!("invalid base64 private key: {error}"))
        })?);
        if decoded.len() != SEED_LEN {
            return Err(UpdaterError::Config(format!(
                "invalid ML-DSA-65 seed length: expected {SEED_LEN} bytes, got {}",
                decoded.len()
            )));
        }
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        seed.copy_from_slice(&decoded);
        Ok(Self { seed })
    }

    /// Encode as `ml-dsa-65-seed:<base64>` inside a zeroizing string buffer.
    pub fn encode(&self) -> Zeroizing<String> {
        let b64 = Zeroizing::new(BASE64.encode(*self.seed));
        Zeroizing::new(format!("{SECRET_SEED_PREFIX}{}", b64.as_str()))
    }

    fn signing_key(&self) -> SigningKey<MlDsa65> {
        let seed: Seed = (*self.seed).into();
        SigningKey::<MlDsa65>::from_seed(&seed)
    }

    /// Derive the corresponding ML-DSA-65 public key.
    pub fn public_key(&self) -> PublicKey {
        let sk = self.signing_key();
        let vk = sk.verifying_key();
        let encoded = vk.encode();
        let mut bytes = [0u8; PUBLIC_KEY_LEN];
        bytes.copy_from_slice(encoded.as_slice());
        PublicKey {
            bytes: Box::new(bytes),
        }
    }

    /// Deterministically sign a canonical [`SignedPayload`] with [`SIGNING_CONTEXT`].
    pub fn sign_payload(&self, payload: &SignedPayload) -> Result<Signature, UpdaterError> {
        let message = payload.canonical_bytes();
        let sk = self.signing_key();
        let sig = sk
            .expanded_key()
            .sign_deterministic(&message, SIGNING_CONTEXT)
            .map_err(|error| {
                UpdaterError::Signature(format!("ML-DSA-65 signing failed: {error}"))
            })?;
        let encoded = sig.encode();
        Signature::from_bytes(encoded.as_slice())
    }
}

/// ML-DSA-65 public (verifying) key embedded in `squark.config` and the app pack.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey {
    bytes: Box<[u8; PUBLIC_KEY_LEN]>,
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublicKey")
            .field("algorithm", &"ml-dsa-65")
            .field("len", &PUBLIC_KEY_LEN)
            .finish()
    }
}

impl PublicKey {
    /// Construct a public key from raw 1952-byte FIPS 204 encoding.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, UpdaterError> {
        if bytes.len() != PUBLIC_KEY_LEN {
            return Err(UpdaterError::Config(format!(
                "invalid ML-DSA-65 public key length: expected {PUBLIC_KEY_LEN} bytes, got {}",
                bytes.len()
            )));
        }
        let mut array = Box::new([0u8; PUBLIC_KEY_LEN]);
        array.copy_from_slice(bytes);
        Ok(Self { bytes: array })
    }

    /// Parse a prefixed public key string (`ml-dsa-65:<base64>`).
    pub fn parse(encoded: &str) -> Result<Self, UpdaterError> {
        let trimmed = encoded.trim();
        let raw_b64 = trimmed.strip_prefix(PUBLIC_KEY_PREFIX).ok_or_else(|| {
            UpdaterError::Config(format!("public key must start with {PUBLIC_KEY_PREFIX:?}"))
        })?;
        let decoded = BASE64
            .decode(raw_b64)
            .map_err(|error| UpdaterError::Config(format!("invalid base64 public key: {error}")))?;
        Self::from_bytes(&decoded)
    }

    /// Encode as `ml-dsa-65:<base64>`.
    pub fn encode(&self) -> String {
        format!(
            "{PUBLIC_KEY_PREFIX}{}",
            BASE64.encode(self.bytes.as_slice())
        )
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    fn verifying_key(&self) -> Result<VerifyingKey<MlDsa65>, UpdaterError> {
        let encoded: EncodedVerifyingKey<MlDsa65> = self
            .bytes
            .as_slice()
            .try_into()
            .map_err(|_| UpdaterError::Signature("invalid public key length".to_owned()))?;
        Ok(VerifyingKey::<MlDsa65>::decode(&encoded))
    }

    /// Verify an ML-DSA-65 signature over a canonical [`SignedPayload`].
    pub fn verify_payload(
        &self,
        payload: &SignedPayload,
        signature: &Signature,
    ) -> Result<(), UpdaterError> {
        let vk = self.verifying_key()?;
        let sig_encoded: EncodedSignature<MlDsa65> = signature
            .bytes
            .as_slice()
            .try_into()
            .map_err(|_| UpdaterError::Signature("invalid signature length".to_owned()))?;
        let sig = ml_dsa::Signature::<MlDsa65>::decode(&sig_encoded)
            .ok_or_else(|| UpdaterError::Signature("malformed ML-DSA-65 signature".to_owned()))?;
        let message = payload.canonical_bytes();
        if vk.verify_with_context(&message, SIGNING_CONTEXT, &sig) {
            Ok(())
        } else {
            Err(UpdaterError::Signature(
                "ML-DSA-65 signature did not match payload".to_owned(),
            ))
        }
    }
}

/// ML-DSA-65 signature over a canonical [`SignedPayload`].
#[derive(Clone, PartialEq, Eq)]
pub struct Signature {
    bytes: Vec<u8>,
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signature")
            .field("algorithm", &"ml-dsa-65")
            .field("len", &self.bytes.len())
            .finish()
    }
}

impl Signature {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, UpdaterError> {
        if bytes.len() != SIGNATURE_LEN {
            return Err(UpdaterError::Signature(format!(
                "invalid ML-DSA-65 signature length: expected {SIGNATURE_LEN} bytes, got {}",
                bytes.len()
            )));
        }
        Ok(Self {
            bytes: bytes.to_vec(),
        })
    }

    /// Parse a prefixed signature string (`ml-dsa-65:<base64>`).
    pub fn parse(encoded: &str) -> Result<Self, UpdaterError> {
        let trimmed = encoded.trim();
        let raw_b64 = trimmed.strip_prefix(SIGNATURE_PREFIX).ok_or_else(|| {
            UpdaterError::Signature(format!("signature must start with {SIGNATURE_PREFIX:?}"))
        })?;
        let decoded = BASE64.decode(raw_b64).map_err(|error| {
            UpdaterError::Signature(format!("invalid base64 signature: {error}"))
        })?;
        Self::from_bytes(&decoded)
    }

    /// Encode as `ml-dsa-65:<base64>`.
    pub fn encode(&self) -> String {
        format!("{SIGNATURE_PREFIX}{}", BASE64.encode(&self.bytes))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Format a 32-byte SHA-256 digest as 64 lowercase hexadecimal characters.
pub fn encode_sha256_hex(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Parse a 64-character lowercase (or uppercase ASCII) hex SHA-256 digest.
pub fn parse_sha256_hex(hex: &str) -> Result<[u8; 32], UpdaterError> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 {
        return Err(UpdaterError::Manifest(format!(
            "sha256 must be 64 hex characters, got {}",
            trimmed.len()
        )));
    }
    let mut out = [0u8; 32];
    let bytes = trimmed.as_bytes();
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, UpdaterError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(UpdaterError::Manifest(
            "sha256 contains non-hexadecimal character".to_owned(),
        )),
    }
}

/// Streaming SHA-256 hasher with a hard byte ceiling.
#[derive(Clone)]
pub struct BoundedHasher {
    hasher: Sha256,
    written: u64,
    limit: u64,
}

impl fmt::Debug for BoundedHasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundedHasher")
            .field("written", &self.written)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl BoundedHasher {
    pub fn new(limit: u64) -> Self {
        Self {
            hasher: Sha256::new(),
            written: 0,
            limit,
        }
    }

    pub fn update(&mut self, chunk: &[u8]) -> Result<(), UpdaterError> {
        let next =
            self.written
                .checked_add(chunk.len() as u64)
                .ok_or(UpdaterError::SizeExceeded {
                    limit: self.limit,
                    actual: u64::MAX,
                })?;
        if next > self.limit {
            return Err(UpdaterError::SizeExceeded {
                limit: self.limit,
                actual: next,
            });
        }
        self.hasher.update(chunk);
        self.written = next;
        Ok(())
    }

    pub fn finalize(self) -> (u64, [u8; 32]) {
        let digest = self.hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        (self.written, out)
    }
}

/// Stream a reader into a SHA-256 digest while enforcing a maximum byte limit.
pub fn hash_reader(mut reader: impl Read, max_bytes: u64) -> Result<(u64, [u8; 32]), UpdaterError> {
    let mut hasher = BoundedHasher::new(max_bytes);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        };
        hasher.update(&buf[..read])?;
    }
    Ok(hasher.finalize())
}

/// Verify a streamed artifact's exact byte size, SHA-256 digest, and ML-DSA-65 signature.
pub fn verify_reader(
    reader: impl Read,
    public_key: &PublicKey,
    payload: &SignedPayload,
    signature: &Signature,
    max_bytes: u64,
) -> Result<(), UpdaterError> {
    if payload.size > max_bytes {
        return Err(UpdaterError::SizeExceeded {
            limit: max_bytes,
            actual: payload.size,
        });
    }
    public_key.verify_payload(payload, signature)?;
    let (actual_size, actual_sha256) = hash_reader(reader, max_bytes)?;
    if actual_size != payload.size {
        return Err(UpdaterError::SizeMismatch {
            expected: payload.size,
            actual: actual_size,
        });
    }
    if actual_sha256 != payload.sha256 {
        return Err(UpdaterError::HashMismatch {
            expected: encode_sha256_hex(&payload.sha256),
            actual: encode_sha256_hex(&actual_sha256),
        });
    }
    Ok(())
}
