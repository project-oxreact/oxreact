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
    BoundedHasher, PUBLIC_KEY_LEN, PUBLIC_KEY_PREFIX, PublicKey, SECRET_SEED_PREFIX, SEED_LEN,
    SIGNATURE_LEN, SIGNATURE_PREFIX, SIGNING_CONTEXT, SecretKey, Signature, SignedPayload,
    encode_sha256_hex, hash_reader, parse_sha256_hex, verify_reader,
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
            &parsed_public,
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
            &public,
            &payload,
            &sig,
            MAX_ARTIFACT_BYTES,
        )
        .unwrap_err();
        assert!(matches!(err, UpdaterError::HashMismatch { .. }));

        // Truncated bytes fail size check.
        let err = verify_reader(
            Cursor::new(b"short"),
            &public,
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
            &public,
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
                &public,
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
                &public,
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
                &public,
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
                &public,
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
        assert!(UpdaterConfig::parse("https://updates.example.com/latest.json", &public).is_ok());
        assert!(UpdaterConfig::parse("http://updates.example.com/latest.json", &public).is_err());
        assert!(
            UpdaterConfig::parse("https://user:pass@updates.example.com/latest.json", &public)
                .is_err()
        );
        assert!(
            UpdaterConfig::parse("https://updates.example.com/latest.json", "ed25519:AAAA")
                .is_err()
        );
    }
}
