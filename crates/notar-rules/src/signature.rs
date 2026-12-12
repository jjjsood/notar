use base64ct::{Base64, Encoding};
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use sha2::{Digest, Sha256};

use crate::{Error, Untrusted};

/// The longest DER encoding of an ECDSA P-256 signature.
const MAX_SIGNATURE_BYTES: usize = 72;

/// The public keys whose signatures on a pack file are accepted.
///
/// A key is the PEM `PUBLIC KEY` (SubjectPublicKeyInfo) of an ECDSA P-256 key pair, which is what
/// `cosign generate-key-pair` writes as `cosign.pub`. A signature is the base64 text that
/// `cosign sign-blob --key cosign.key <pack file>` prints: an ASN.1 DER ECDSA signature over the
/// SHA-256 of the file, in either S form. Its trailing newline may stay.
#[derive(Debug)]
pub struct TrustedKeys(Vec<VerifyingKey>);

impl TrustedKeys {
    /// The keys in `keys`, each a PEM text.
    ///
    /// # Errors
    ///
    /// [`Untrusted::Key`] with the position of the first text that is no P-256 public key in
    /// PEM, such as a private key or an RSA key, and for an empty list.
    pub fn from_pem(keys: &[&str]) -> Result<Self, Error> {
        if keys.is_empty() {
            return Err(key_error(0, "no key is given".to_owned()));
        }
        let parsed: Result<Vec<_>, _> = keys
            .iter()
            .enumerate()
            .map(|(index, pem)| {
                VerifyingKey::from_public_key_pem(pem).map_err(|e| key_error(index, e.to_string()))
            })
            .collect();
        parsed.map(Self)
    }
}

fn key_error(index: usize, message: String) -> Error {
    Error::Untrusted(Untrusted::Key { index, message })
}

fn signature_error(message: &str) -> Error {
    Error::Untrusted(Untrusted::Signature {
        message: message.to_owned(),
    })
}

/// Accepts `signature` when it verifies over `bytes` under one of `keys`.
pub(crate) fn verify(bytes: &[u8], signature: &[u8], keys: &TrustedKeys) -> Result<(), Error> {
    let mut der = [0_u8; MAX_SIGNATURE_BYTES];
    let der = Base64::decode(signature.trim_ascii(), &mut der)
        .map_err(|_| signature_error("not base64 of at most 72 bytes"))?;
    let signature = Signature::from_der(der)
        .map_err(|_| signature_error("not an ASN.1 DER ECDSA signature"))?;
    let digest = Sha256::digest(bytes);
    if keys
        .0
        .iter()
        .any(|key| key.verify_prehash(&digest, &signature).is_ok())
    {
        Ok(())
    } else {
        Err(Error::Untrusted(Untrusted::Mismatch))
    }
}
