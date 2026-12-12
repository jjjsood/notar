//! The pack file: the files of one pack in one byte string.
//!
//! The bytes are a magic line `notar-pack 1`, then the entries. Each entry is the length of its
//! path as a `u32`, the path in UTF-8, the length of its content as a `u64`, and the content,
//! with every number big-endian. The first entry is `manifest.xml`.

use crate::pack::pack_relative;
use crate::{Error, Pack, TrustedKeys, Untrusted, signature};

const MAGIC: &[u8] = b"notar-pack 1\n";
const MANIFEST: &str = "manifest.xml";

impl Pack {
    /// Loads the pack held in `bytes`, the content of one pack file.
    ///
    /// # Errors
    ///
    /// [`Error::Defective`] for bytes that are no pack file, such as a length beyond the bytes
    /// that remain. Otherwise those of [`Pack::load`].
    pub fn from_pack_file(bytes: &[u8]) -> Result<Self, Error> {
        Self::load(&entries(bytes)?)
    }

    /// Loads the pack held in `bytes` once `signature`, the text `cosign sign-blob --key` prints,
    /// verifies over all of them under a key of `keys`, see [`TrustedKeys`]. A signature that is
    /// absent, unread or unverified is [`Error::Untrusted`].
    pub fn from_signed_pack_file(
        bytes: &[u8],
        signature: Option<&[u8]>,
        keys: &TrustedKeys,
    ) -> Result<Self, Error> {
        let signature = signature.ok_or(Error::Untrusted(Untrusted::Unsigned))?;
        signature::verify(bytes, signature, keys)?;
        Self::from_pack_file(bytes)
    }
}

fn defective(message: String) -> Error {
    Error::Defective {
        position: None,
        message,
    }
}

/// The (path, content) entries of a pack file, which borrow from `bytes`.
fn entries(bytes: &[u8]) -> Result<Vec<(&str, &[u8])>, Error> {
    let Some(mut rest) = bytes.strip_prefix(MAGIC) else {
        return Err(defective("not a pack file".to_owned()));
    };
    let mut entries: Vec<(&str, &[u8])> = Vec::new();
    while !rest.is_empty() {
        let mut take = |length: usize| {
            let held = rest.split_at_checked(length);
            let (head, tail) = held.ok_or_else(|| {
                let at = bytes.len() - rest.len();
                defective(format!("the pack file is cut short at byte {at}"))
            })?;
            rest = tail;
            Ok::<_, Error>(head)
        };
        let path_length = u32::from_be_bytes(array(take(4)?));
        let path = take(usize::try_from(path_length).unwrap_or(usize::MAX))?;
        let path = std::str::from_utf8(path)
            .map_err(|_| defective("a path in the pack file is not UTF-8".to_owned()))?;
        if !pack_relative(path) {
            return Err(defective(format!(
                "{path:?} is not a pack-relative file path"
            )));
        }
        if entries.is_empty() && path != MANIFEST {
            return Err(defective(format!(
                "the first entry is {path}, not {MANIFEST}"
            )));
        }
        let content_length = u64::from_be_bytes(array(take(8)?));
        let content = take(usize::try_from(content_length).unwrap_or(usize::MAX))?;
        entries.push((path, content));
    }
    if entries.is_empty() {
        return Err(defective("the pack file holds no entry".to_owned()));
    }
    Ok(entries)
}

/// The `N` bytes `bytes` holds, which the caller took with that length.
fn array<const N: usize>(bytes: &[u8]) -> [u8; N] {
    bytes.try_into().expect("the caller took N bytes")
}
