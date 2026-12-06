// SPDX-License-Identifier: MIT
//! Post-quantum ML-DSA-65 application updater signing, verification, and manifest evaluation.

pub mod archive;
pub mod crypto;
pub mod error;
pub mod install;
pub mod manifest;

pub use archive::{
    MAX_ARCHIVE_ENTRIES, MAX_EXTRACTED_BYTES, create_app_archive, extract_app_archive,
};
pub use crypto::{
    BoundedHasher, MAX_PUBLIC_KEYS, PUBLIC_KEY_LEN, PUBLIC_KEY_PREFIX, PublicKey, PublicKeys,
    SECRET_SEED_PREFIX, SEED_LEN, SIGNATURE_LEN, SIGNATURE_PREFIX, SIGNING_CONTEXT, SecretKey,
    Signature, SignedPayload, encode_sha256_hex, hash_reader, parse_sha256_hex, verify_reader,
};
pub use error::UpdaterError;
pub use install::{
    InstallOutcome, LinuxTarget, apply_linux_update, apply_macos_bundle_update,
    apply_windows_nsis_update, cleanup_stale_artifacts, ensure_dir_writable, nsis_install_args,
    resolve_linux_target, resolve_macos_bundle,
};
pub use manifest::{
    MAX_ARTIFACT_BYTES, MAX_MANIFEST_BYTES, PlatformArtifact, ReleaseManifest, SignedFragment,
    Target, UpdaterConfig, VerifiedUpdate, evaluate_manifest, require_upgrade, validate_https_url,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Cursor;

    use semver::Version;

    use super::*;

    fn sign_artifact(
        secret: &SecretKey,
        app: &str,
        target: Target,
        version: &str,
        bytes: &[u8],
    ) -> (SignedPayload, Signature) {
        let (size, sha256) = hash_reader(Cursor::new(bytes), MAX_ARTIFACT_BYTES).unwrap();
        let payload = SignedPayload {
            app: app.to_owned(),
            target,
            version: Version::parse(version).unwrap(),
            size,
            sha256,
        };
        let sig = secret.sign_payload(&payload).unwrap();
        (payload, sig)
    }

    #[test]
    fn keygen_sign_and_verify_round_trip() {
        let secret = SecretKey::generate().unwrap();
        let encoded_secret = secret.encode();
        assert!(encoded_secret.starts_with(SECRET_SEED_PREFIX));
        let parsed_secret = SecretKey::parse(&encoded_secret).unwrap();

        let public = secret.public_key();
        assert_eq!(public, parsed_secret.public_key());
        let encoded_public = public.encode();
        assert!(encoded_public.starts_with(PUBLIC_KEY_PREFIX));
        let parsed_public = PublicKey::parse(&encoded_public).unwrap();
        assert_eq!(public, parsed_public);

        let artifact = b"synthetic appimage bytes v1.2.0";
        let (payload, sig) = sign_artifact(
            &secret,
            "org.example.notes",
            Target::LinuxX86_64,
            "1.2.0",
            artifact,
        );
        let parsed_sig = Signature::parse(&sig.encode()).unwrap();

        verify_reader(
            Cursor::new(artifact),
            &PublicKeys::single(parsed_public.clone()),
            &payload,
            &parsed_sig,
            MAX_ARTIFACT_BYTES,
        )
        .unwrap();
    }

    #[test]
    fn rejects_tampered_bytes_and_cross_app_target_version_substitution() {
        let secret = SecretKey::from_seed([0x42; SEED_LEN]);
        let public = secret.public_key();
        let artifact = b"genuine release payload";
        let (payload, sig) = sign_artifact(
            &secret,
            "org.example.notes",
            Target::DarwinAarch64,
            "2.0.0",
            artifact,
        );

        // Tampered bytes fail hash check.
        let err = verify_reader(
            Cursor::new(b"tampered release payloa"),
            &PublicKeys::single(public.clone()),
            &payload,
            &sig,
            MAX_ARTIFACT_BYTES,
        )
        .unwrap_err();
        assert!(matches!(err, UpdaterError::HashMismatch { .. }));

        // Truncated bytes fail size check.
        let err = verify_reader(
            Cursor::new(b"short"),
            &PublicKeys::single(public.clone()),
            &payload,
            &sig,
            MAX_ARTIFACT_BYTES,
        )
        .unwrap_err();
        assert!(matches!(err, UpdaterError::SizeMismatch { .. }));

        // Swapped app ID fails signature verification.
        let mut wrong_app = payload.clone();
        wrong_app.app = "org.evil.other".to_owned();
        assert!(matches!(
            public.verify_payload(&wrong_app, &sig),
            Err(UpdaterError::Signature(_))
        ));

        // Swapped target triple fails signature verification (universal macOS targets signed separately).
        let mut wrong_target = payload.clone();
        wrong_target.target = Target::DarwinX86_64;
        assert!(matches!(
            public.verify_payload(&wrong_target, &sig),
            Err(UpdaterError::Signature(_))
        ));

        // Swapped version fails signature verification.
        let mut wrong_version = payload.clone();
        wrong_version.version = Version::parse("2.0.1").unwrap();
        assert!(matches!(
            public.verify_payload(&wrong_version, &sig),
            Err(UpdaterError::Signature(_))
        ));

        // Wrong public key fails signature verification.
        let other_public = SecretKey::from_seed([0x99; SEED_LEN]).public_key();
        assert!(matches!(
            other_public.verify_payload(&payload, &sig),
            Err(UpdaterError::Signature(_))
        ));
    }

    #[test]
    fn manifest_evaluation_enforces_upgrades_https_bounds_and_signatures() {
        let secret = SecretKey::from_seed([0x11; SEED_LEN]);
        let public = secret.public_key();
        let artifact = b"new binary content";
        let (payload, sig) = sign_artifact(
            &secret,
            "org.example.app",
            Target::LinuxX86_64,
            "1.2.0",
            artifact,
        );

        let mut platforms = BTreeMap::new();
        platforms.insert(
            Target::LinuxX86_64.as_str().to_owned(),
            PlatformArtifact {
                url: "https://releases.example.com/app-1.2.0.AppImage".to_owned(),
                sha256: encode_sha256_hex(&payload.sha256),
                size: payload.size,
                signature: sig.encode(),
            },
        );
        let manifest = ReleaseManifest {
            version: "1.2.0".to_owned(),
            pub_date: Some("2026-12-06T00:00:00Z".to_owned()),
            notes: Some("Bug fixes and stability improvements".to_owned()),
            platforms,
        };

        // Upgrade from 1.1.0 succeeds.
        let verified = evaluate_manifest(
            &manifest,
            "org.example.app",
            &Version::parse("1.1.0").unwrap(),
            Target::LinuxX86_64,
            &PublicKeys::single(public.clone()),
        )
        .unwrap()
        .expect("update should be available");
        assert_eq!(verified.version, Version::parse("1.2.0").unwrap());
        assert_eq!(verified.size, artifact.len() as u64);

        // Same version returns None.
        assert!(
            evaluate_manifest(
                &manifest,
                "org.example.app",
                &Version::parse("1.2.0").unwrap(),
                Target::LinuxX86_64,
                &PublicKeys::single(public.clone()),
            )
            .unwrap()
            .is_none()
        );

        // Downgrade returns None from evaluate_manifest and Err from require_upgrade.
        assert!(
            evaluate_manifest(
                &manifest,
                "org.example.app",
                &Version::parse("2.0.0").unwrap(),
                Target::LinuxX86_64,
                &PublicKeys::single(public.clone()),
            )
            .unwrap()
            .is_none()
        );
        assert!(matches!(
            require_upgrade(
                &Version::parse("2.0.0").unwrap(),
                &Version::parse("1.2.0").unwrap(),
            ),
            Err(UpdaterError::Downgrade { .. })
        ));

        // HTTP URL rejected.
        let mut http_manifest = manifest.clone();
        http_manifest.platforms.get_mut("linux-x86_64").unwrap().url =
            "http://releases.example.com/app.AppImage".to_owned();
        assert!(matches!(
            evaluate_manifest(
                &http_manifest,
                "org.example.app",
                &Version::parse("1.1.0").unwrap(),
                Target::LinuxX86_64,
                &PublicKeys::single(public.clone()),
            ),
            Err(UpdaterError::Manifest(_))
        ));

        // Oversized artifact rejected.
        let mut big_manifest = manifest.clone();
        big_manifest.platforms.get_mut("linux-x86_64").unwrap().size = MAX_ARTIFACT_BYTES + 1;
        assert!(matches!(
            evaluate_manifest(
                &big_manifest,
                "org.example.app",
                &Version::parse("1.1.0").unwrap(),
                Target::LinuxX86_64,
                &PublicKeys::single(public.clone()),
            ),
            Err(UpdaterError::SizeExceeded { .. })
        ));

        // Oversized manifest JSON rejected.
        let huge = vec![b' '; (MAX_MANIFEST_BYTES as usize) + 1];
        assert!(matches!(
            ReleaseManifest::parse_json(&huge),
            Err(UpdaterError::SizeExceeded { .. })
        ));
    }

    #[test]
    fn config_rejects_non_https_and_credentials_and_unknown_key_prefix() {
        let public = SecretKey::from_seed([7u8; SEED_LEN]).public_key().encode();
        let parse =
            |endpoint: &str, key: &str| UpdaterConfig::parse::<&str>(endpoint, Some(key), None);
        assert!(parse("https://updates.example.com/latest.json", &public).is_ok());
        assert!(parse("http://updates.example.com/latest.json", &public).is_err());
        assert!(parse("https://user:pass@updates.example.com/latest.json", &public).is_err());
        assert!(parse("https://updates.example.com/latest.json", "ed25519:AAAA").is_err());
    }

    fn key(seed: u8) -> SecretKey {
        SecretKey::from_seed([seed; SEED_LEN])
    }

    fn signed_manifest(secret: &SecretKey, artifact: &[u8]) -> ReleaseManifest {
        let (payload, sig) = sign_artifact(
            secret,
            "org.example.app",
            Target::LinuxX86_64,
            "1.2.0",
            artifact,
        );
        let mut platforms = BTreeMap::new();
        platforms.insert(
            "linux-x86_64".to_owned(),
            PlatformArtifact {
                url: "https://downloads.example.com/app.AppImage".to_owned(),
                sha256: encode_sha256_hex(&payload.sha256),
                size: artifact.len() as u64,
                signature: sig.encode(),
            },
        );
        ReleaseManifest {
            version: "1.2.0".to_owned(),
            pub_date: None,
            notes: None,
            platforms,
        }
    }

    fn evaluate(
        manifest: &ReleaseManifest,
        keys: &PublicKeys,
    ) -> Result<Option<VerifiedUpdate>, UpdaterError> {
        evaluate_manifest(
            manifest,
            "org.example.app",
            &Version::parse("1.1.0").unwrap(),
            Target::LinuxX86_64,
            keys,
        )
    }

    #[test]
    fn a_release_signed_by_any_listed_key_is_accepted_and_by_none_is_refused() {
        let artifact = b"release bytes";
        let primary = key(1);
        let backup = key(2);
        let stranger = key(3);
        let listed = PublicKeys::new(vec![primary.public_key(), backup.public_key()]).unwrap();

        // Signed with the first key, and with the second key.
        for signer in [&primary, &backup] {
            let manifest = signed_manifest(signer, artifact);
            let verified = evaluate(&manifest, &listed).unwrap().expect("offered");
            assert_eq!(verified.version, Version::parse("1.2.0").unwrap());
            // The staged-file check accepts the same signature.
            verify_reader(
                Cursor::new(artifact),
                &listed,
                &verified.payload(),
                &verified.signature,
                MAX_ARTIFACT_BYTES,
            )
            .unwrap();
        }

        // A key that is not listed is refused, by the manifest check and by the
        // staged-file check, and the error names how many keys were tried.
        let manifest = signed_manifest(&stranger, artifact);
        let error = evaluate(&manifest, &listed).unwrap_err();
        assert!(
            matches!(&error, UpdaterError::Signature(m) if m.contains("any of the 2 accepted keys")),
            "{error}"
        );
        let verified = evaluate(&manifest, &PublicKeys::single(stranger.public_key()))
            .unwrap()
            .unwrap();
        let error = verify_reader(
            Cursor::new(artifact),
            &listed,
            &verified.payload(),
            &verified.signature,
            MAX_ARTIFACT_BYTES,
        )
        .unwrap_err();
        assert!(matches!(error, UpdaterError::Signature(_)));

        // One listed key is the same as the single-key form, with its message.
        let error = evaluate(&manifest, &PublicKeys::single(primary.public_key())).unwrap_err();
        assert!(
            matches!(&error, UpdaterError::Signature(m) if m == "ML-DSA-65 signature did not match payload"),
            "{error}"
        );

        // Listing a key does not weaken the other checks: a valid signature
        // from a listed key still cannot be moved to another file.
        let manifest = signed_manifest(&backup, artifact);
        let verified = evaluate(&manifest, &listed).unwrap().unwrap();
        let error = verify_reader(
            Cursor::new(b"other bytes!!"),
            &listed,
            &verified.payload(),
            &verified.signature,
            MAX_ARTIFACT_BYTES,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            UpdaterError::HashMismatch { .. } | UpdaterError::SizeMismatch { .. }
        ));
    }

    #[test]
    fn the_key_list_is_validated() {
        let encoded: Vec<String> = (1..=5)
            .map(|seed| key(seed).public_key().encode())
            .collect();
        let endpoint = "https://updates.example.com/latest.json";

        // One to MAX_PUBLIC_KEYS distinct keys.
        for count in 1..=MAX_PUBLIC_KEYS {
            let config = UpdaterConfig::parse(endpoint, None, Some(&encoded[..count])).unwrap();
            assert_eq!(config.public_keys.len(), count);
            assert_eq!(config.public_keys.encode(), encoded[..count]);
        }
        assert_eq!(MAX_PUBLIC_KEYS, 4);
        let error = UpdaterConfig::parse(endpoint, None, Some(&encoded[..5])).unwrap_err();
        assert!(error.to_string().contains("at most 4"), "{error}");

        // Empty, duplicated, malformed or foreign-scheme entries.
        let empty: [&str; 0] = [];
        assert!(UpdaterConfig::parse(endpoint, None, Some(&empty)).is_err());
        let duplicated = [
            encoded[0].clone(),
            encoded[1].clone(),
            format!(" {} ", encoded[0]),
        ];
        let error = UpdaterConfig::parse(endpoint, None, Some(&duplicated)).unwrap_err();
        assert!(error.to_string().contains("repeats"), "{error}");
        let error = UpdaterConfig::parse(
            endpoint,
            None,
            Some(&[encoded[0].as_str(), "ml-dsa-65:AAAA"]),
        )
        .unwrap_err();
        assert!(error.to_string().contains("public key 2"), "{error}");
        assert!(UpdaterConfig::parse(endpoint, None, Some(&["ed25519:AAAA"])).is_err());

        // Exactly one of publicKey and publicKeys.
        let both =
            UpdaterConfig::parse(endpoint, Some(&encoded[0]), Some(&encoded[..1])).unwrap_err();
        assert!(both.to_string().contains("not both"), "{both}");
        let neither = UpdaterConfig::parse::<&str>(endpoint, None, None).unwrap_err();
        assert!(
            neither
                .to_string()
                .contains("needs publicKey or publicKeys"),
            "{neither}"
        );
        let single = UpdaterConfig::parse::<&str>(endpoint, Some(&encoded[2]), None).unwrap();
        assert_eq!(single.public_keys.encode(), vec![encoded[2].clone()]);
    }
}
