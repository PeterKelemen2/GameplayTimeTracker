//! The confirmation hash of a launch config ([ADR 0018]).
//!
//! SHA-256 over a version tag, then the kind, the target, the arguments and the working directory.
//! Each text is written as its length in bytes (8 bytes, big-endian) followed by its UTF-8 bytes,
//! and each optional field first writes one byte: `0` for none, `1` for a value. No two different
//! sets of fields therefore write the same bytes: a target that ends in what looks like arguments
//! cannot pass for a shorter target with those arguments, and "no arguments" differs from "empty
//! arguments".
//!
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md

use sha2::{Digest, Sha256};

use crate::model::LaunchKind;

/// Changes only if the encoding below changes; every stored hash then stops matching, and each
/// config is confirmed again on its next launch.
const VERSION_TAG: &str = "gtt.launch-confirmation.v1";

fn write_text(hasher: &mut Sha256, text: &str) {
    let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
    hasher.update(len.to_be_bytes());
    hasher.update(text.as_bytes());
}

fn write_optional(hasher: &mut Sha256, text: Option<&str>) {
    match text {
        None => hasher.update([0_u8]),
        Some(text) => {
            hasher.update([1_u8]);
            write_text(hasher, text);
        }
    }
}

/// The hash that `game_launch_config.confirmed_hash` stores for these fields, as stored (not as
/// the launcher resolves them: no default working directory is filled in).
#[must_use]
pub fn confirmation_hash(
    kind: LaunchKind,
    target: &str,
    arguments: Option<&str>,
    working_directory: Option<&str>,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    write_text(&mut hasher, VERSION_TAG);
    write_text(
        &mut hasher,
        match kind {
            LaunchKind::Executable => "executable",
            LaunchKind::Uri => "uri",
        },
    );
    write_text(&mut hasher, target);
    write_optional(&mut hasher, arguments);
    write_optional(&mut hasher, working_directory);
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: LaunchKind = LaunchKind::Executable;

    #[test]
    fn the_same_fields_give_the_same_hash() {
        assert_eq!(
            confirmation_hash(EXE, "/g/a", Some("-x"), Some("/g")),
            confirmation_hash(EXE, "/g/a", Some("-x"), Some("/g"))
        );
    }

    #[test]
    fn every_field_counts() {
        let base = confirmation_hash(EXE, "/g/a", Some("-x"), Some("/g"));
        let others = [
            confirmation_hash(LaunchKind::Uri, "/g/a", Some("-x"), Some("/g")),
            confirmation_hash(EXE, "/g/b", Some("-x"), Some("/g")),
            confirmation_hash(EXE, "/g/a", Some("-y"), Some("/g")),
            confirmation_hash(EXE, "/g/a", None, Some("/g")),
            confirmation_hash(EXE, "/g/a", Some("-x"), Some("/h")),
            confirmation_hash(EXE, "/g/a", Some("-x"), None),
        ];
        for other in others {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn fields_cannot_be_shifted_into_each_other() {
        // Plain concatenation would make all of these equal.
        let a = confirmation_hash(EXE, "/g/a -x", None, None);
        let b = confirmation_hash(EXE, "/g/a", Some(" -x"), None);
        let c = confirmation_hash(EXE, "/g/a", None, Some(" -x"));
        let d = confirmation_hash(EXE, "/g/a", Some(""), None);
        let e = confirmation_hash(EXE, "/g/a", None, Some(""));
        let f = confirmation_hash(EXE, "/g/a", None, None);
        let all = [a, b, c, d, e, f];
        for (i, x) in all.iter().enumerate() {
            for y in &all[i + 1..] {
                assert_ne!(x, y);
            }
        }
    }

    #[test]
    fn the_encoding_is_stable() {
        // A change here voids every stored confirmation: bump VERSION_TAG on purpose instead.
        let hash = confirmation_hash(EXE, "/g/a", Some("-x"), None);
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex.len(), 64);
        assert_eq!(hex, STABLE_HEX);
    }

    /// Computed independently: `sha256(be64(26) "gtt.launch-confirmation.v1" be64(10) "executable"
    /// be64(4) "/g/a" 01 be64(2) "-x" 00)`.
    const STABLE_HEX: &str = "092411936388dacd25db7ca7308a9bbf5374f677b7e1e5becb97d8977676a229";
}
