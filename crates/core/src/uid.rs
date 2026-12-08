//! DICOM UID generation.
//!
//! UIDs are generated under the `2.25` root (UUID-derived, PS3.5 B.2), or
//! under the organization root configured once for the process by
//! [`set_uid_root`]. The viewer, the image and the seed tool configure it with
//! [`set_configured_uid_root`] (`uidPrefix` of the viewer's `config.json`,
//! `OXIDEVIEWER_UID_PREFIX` of the image and of the seed tool): OxideViewer's
//! own root, [`OXIDEVIEWER_UID_ROOT`], unless one is given (`2.25` for UUID
//! UIDs). An invalid
//! root is kept as such: the encoders (SEG, SR, ANN) then refuse to write
//! anything, with [`check_uid_root`]'s error, rather than silently using
//! another root than the one the deployment asked for.

use std::sync::RwLock;

/// Longest UID (PS3.5 9.1).
pub const MAX_UID_LEN: usize = 64;
/// Longest configured root: the rest of a UID, at least 23 characters, is
/// a `.` and at least 22 random digits (73 bits), enough for UIDs never to
/// collide.
pub const MAX_ROOT_LEN: usize = 40;
/// Random digits of a UID under a configured root: as many as fit, at most
/// 36 (the 122 random bits of a UUID v4 hold 36 decimal digits).
const MAX_RANDOM_DIGITS: usize = 36;

/// OxideViewer's UID root (under Alambec's private enterprise number 64398):
/// the default of `uidPrefix` / `OXIDEVIEWER_UID_PREFIX`.
pub const OXIDEVIEWER_UID_ROOT: &str = "1.3.6.1.4.1.64398.1.1.2.1";
/// The root of UUID-derived UIDs (PS3.5 B.2): configured, it gives
/// `2.25.<UUID as a decimal integer>`, never random digits under `2.25`.
pub const UUID_ROOT: &str = "2.25";

/// Why a configured UID root is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UidRootError {
    #[error("préfixe d'UID vide")]
    Empty,
    #[error(
        "préfixe d'UID trop long : {len} caractères, {max} au plus (un UID fait 64 caractères au plus, le reste est aléatoire)"
    )]
    TooLong { len: usize, max: usize },
    #[error("préfixe d'UID « {0} » invalide : seuls des chiffres et des points sont permis")]
    InvalidCharacter(String),
    #[error(
        "préfixe d'UID « {0} » invalide : composant vide (deux points de suite, ou un point au début)"
    )]
    EmptyComponent(String),
    #[error(
        "préfixe d'UID « {0} » invalide : un composant ne commence pas par 0 (sauf « 0 » seul)"
    )]
    LeadingZero(String),
    #[error(
        "préfixe d'UID « {0} » invalide : il commence par 0, 1 ou 2 (racine ISO, ITU-T ou commune)"
    )]
    BadArc(String),
}

/// The root used for the UIDs generated in this process.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Root {
    /// `2.25.<UUID as a decimal integer>`.
    Uuid,
    /// `<root>.<random digits>`.
    Custom(String),
    /// A configured root that was refused.
    Invalid(UidRootError),
}

static ROOT: RwLock<Root> = RwLock::new(Root::Uuid);

/// Counter of the reproducible mode ([`set_reproducible`]): `None` outside it.
static SEQUENCE: RwLock<Option<u64>> = RwLock::new(None);

/// Makes [`generate_uid`] reproducible: with `Some(seed)`, the UIDs it gives are
/// named by `seed` and by their rank since (`uid_from_name`), so the same
/// calls in the same order under the same root write the same bytes. For
/// fixtures only (the examples that write files compared run to run); never
/// set by the viewer. `None` goes back to random UIDs.
///
/// For examples only: it changes a process-wide state, so it must not be used in tests that run in
/// parallel (its one test is an integration test, `tests/uid_reproducible.rs`, a process of its own).
#[doc(hidden)]
pub fn set_reproducible(seed: Option<u64>) {
    *SEQUENCE.write().unwrap_or_else(|e| e.into_inner()) = seed.map(|s| s << 32);
}

/// Whether `uid` is a valid DICOM UID: digits and dots, no empty component
/// nor leading zero (`0` alone is allowed), at most [`MAX_UID_LEN`]
/// characters.
pub fn is_valid_uid(uid: &str) -> bool {
    !uid.is_empty()
        && uid.len() <= MAX_UID_LEN
        && uid.split('.').all(|c| {
            !c.is_empty()
                && c.bytes().all(|b| b.is_ascii_digit())
                && (c == "0" || !c.starts_with('0'))
        })
}

/// Checks a UID root and returns it without surrounding blanks nor a
/// trailing `.`: digits and dots only, components without a leading zero
/// (`0` alone is allowed), the first one 0, 1 or 2, at most
/// [`MAX_ROOT_LEN`] characters.
pub fn validate_uid_root(root: &str) -> Result<String, UidRootError> {
    let root = root.trim();
    let root = root.strip_suffix('.').unwrap_or(root);
    if root.is_empty() {
        return Err(UidRootError::Empty);
    }
    if !root.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(UidRootError::InvalidCharacter(root.to_owned()));
    }
    if root.len() > MAX_ROOT_LEN {
        return Err(UidRootError::TooLong {
            len: root.len(),
            max: MAX_ROOT_LEN,
        });
    }
    for component in root.split('.') {
        if component.is_empty() {
            return Err(UidRootError::EmptyComponent(root.to_owned()));
        }
        if component.len() > 1 && component.starts_with('0') {
            return Err(UidRootError::LeadingZero(root.to_owned()));
        }
    }
    if !matches!(root.split('.').next(), Some("0" | "1" | "2")) {
        return Err(UidRootError::BadArc(root.to_owned()));
    }
    Ok(root.to_owned())
}

/// Sets the root of the UIDs generated from now on: `None` (or blank), or
/// [`UUID_ROOT`], gives `2.25.<UUID>`; an invalid root is refused and
/// remembered, so that the encoders refuse to write until a valid one is set.
pub fn set_uid_root(root: Option<&str>) -> Result<(), UidRootError> {
    let (state, result) = match root.map(str::trim).filter(|r| !r.is_empty()) {
        None => (Root::Uuid, Ok(())),
        Some(root) => match validate_uid_root(root) {
            Ok(root) if root == UUID_ROOT => (Root::Uuid, Ok(())),
            Ok(root) => (Root::Custom(root), Ok(())),
            Err(e) => (Root::Invalid(e.clone()), Err(e)),
        },
    };
    *ROOT.write().unwrap_or_else(|e| e.into_inner()) = state;
    result
}

/// Sets the root a deployment asked for (`uidPrefix`, `OXIDEVIEWER_UID_PREFIX`):
/// [`OXIDEVIEWER_UID_ROOT`] when none is given (`None` or blank), else as
/// [`set_uid_root`] (`2.25` for UUID UIDs).
pub fn set_configured_uid_root(root: Option<&str>) -> Result<(), UidRootError> {
    let root = root.map(str::trim).filter(|r| !r.is_empty());
    set_uid_root(Some(root.unwrap_or(OXIDEVIEWER_UID_ROOT)))
}

/// `Err` when the configured root was refused: nothing must be generated
/// under it.
pub fn check_uid_root() -> Result<(), UidRootError> {
    match &*ROOT.read().unwrap_or_else(|e| e.into_inner()) {
        Root::Invalid(e) => Err(e.clone()),
        _ => Ok(()),
    }
}

/// The configured root, `None` for `2.25`.
pub fn uid_root() -> Option<String> {
    match &*ROOT.read().unwrap_or_else(|e| e.into_inner()) {
        Root::Custom(root) => Some(root.clone()),
        _ => None,
    }
}

/// A new UID: under the configured root, else (no root, or a refused one)
/// under `2.25`.
pub fn generate_uid() -> String {
    if SEQUENCE.read().unwrap_or_else(|e| e.into_inner()).is_some() {
        let mut sequence = SEQUENCE.write().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = sequence.as_mut() {
            *n += 1;
            return uid_from_name(&format!("OxideViewer reproducible UID\u{0}{n}"));
        }
    }
    match uid_root() {
        Some(root) => uid_under(&root),
        None => uuid_uid(),
    }
}

/// `2.25.<UUID v4 as a decimal integer>`.
fn uuid_uid() -> String {
    format!("2.25.{}", uuid::Uuid::new_v4().as_u128())
}

/// `<root>.<random digits>`, as long as a UID can be (at most 36 random
/// digits), the first digit never 0. `root` is valid (see
/// [`validate_uid_root`]).
pub fn uid_under(root: &str) -> String {
    // 122 random bits.
    digits_under(root, uuid::Uuid::new_v4().as_u128() >> 6)
}

/// `<root>.<digits of bits>`: the first digit from 1 to 9, the others from
/// the rest of `bits`, as many as fit (at most 36).
fn digits_under(root: &str, bits: u128) -> String {
    let digits = (MAX_UID_LEN - root.len() - 1).min(MAX_RANDOM_DIGITS);
    let first = 1 + (bits % 9);
    let rest = (bits / 9) % 10u128.pow(digits as u32 - 1);
    format!("{root}.{first}{rest:0width$}", width = digits - 1)
}

/// The UID named by `name`: always the same for the same name under the
/// same root, a new one for another name. Under the configured root as
/// [`generate_uid`] (its digits from a 128-bit FNV-1a of the name), else
/// `2.25.<a name-based UUID v8 as a decimal integer>`. The root is the one
/// in force when called: the same name gives another UID after a change of
/// `uidPrefix`, so what must keep its UID stores it once made (e.g. the
/// Tracking UID given to a segment copied from a SEG that has none, carried
/// by the segment and the reading draft).
pub fn uid_from_name(name: &str) -> String {
    named_uid(uid_root().as_deref(), name)
}

fn named_uid(root: Option<&str>, name: &str) -> String {
    // FNV-1a, 128 bits.
    let hash = name
        .bytes()
        .fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128, |h, b| {
            (h ^ u128::from(b)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
        });
    match root {
        Some(root) => digits_under(root, hash >> 6),
        None => {
            // Version 8 (bits 76–79), RFC variant (bits 62–63): RFC 9562.
            let uuid = (hash & !(0xF << 76) & !(0b11 << 62)) | (0x8 << 76) | (0b10 << 62);
            format!("2.25.{uuid}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_uids_are_valid_and_unique() {
        // No root is configured by the unit tests (see tests/uid_root.rs).
        let a = generate_uid();
        let b = generate_uid();
        assert!(a.starts_with("2.25."));
        assert!(is_valid_uid(&a));
        assert_ne!(a, b);
    }

    #[test]
    fn roots_are_validated() {
        assert_eq!(
            validate_uid_root("1.2.826.0.1.3680043.10.543"),
            Ok("1.2.826.0.1.3680043.10.543".into())
        );
        assert_eq!(validate_uid_root(" 1.2.3. "), Ok("1.2.3".into()));
        assert_eq!(validate_uid_root("2.25.0.1"), Ok("2.25.0.1".into()));
        assert_eq!(validate_uid_root(""), Err(UidRootError::Empty));
        assert_eq!(validate_uid_root("."), Err(UidRootError::Empty));
        assert!(matches!(
            validate_uid_root("1.2.a"),
            Err(UidRootError::InvalidCharacter(_))
        ));
        assert!(matches!(
            validate_uid_root("1.2 .3"),
            Err(UidRootError::InvalidCharacter(_))
        ));
        assert!(matches!(
            validate_uid_root("1..2"),
            Err(UidRootError::EmptyComponent(_))
        ));
        assert!(matches!(
            validate_uid_root(".1.2"),
            Err(UidRootError::EmptyComponent(_))
        ));
        assert!(matches!(
            validate_uid_root("1.02.3"),
            Err(UidRootError::LeadingZero(_))
        ));
        assert!(matches!(
            validate_uid_root("3.1"),
            Err(UidRootError::BadArc(_))
        ));
        let long = format!("1.2.{}", "3".repeat(40));
        assert_eq!(
            validate_uid_root(&long),
            Err(UidRootError::TooLong {
                len: 44,
                max: MAX_ROOT_LEN
            })
        );
        let longest = format!("1.2.{}", "3".repeat(MAX_ROOT_LEN - 4));
        assert!(validate_uid_root(&longest).is_ok());
    }

    #[test]
    fn oxideviewer_s_root_is_valid_and_leaves_room_for_random_digits() {
        assert_eq!(
            validate_uid_root(OXIDEVIEWER_UID_ROOT).as_deref(),
            Ok(OXIDEVIEWER_UID_ROOT)
        );
        let uid = uid_under(OXIDEVIEWER_UID_ROOT);
        assert!(is_valid_uid(&uid), "{uid}");
        assert_eq!(
            uid.len(),
            OXIDEVIEWER_UID_ROOT.len() + 1 + MAX_RANDOM_DIGITS
        );
    }

    #[test]
    fn errors_say_what_is_wrong() {
        let e = validate_uid_root(&format!("1.{}", "2".repeat(50))).unwrap_err();
        assert!(e.to_string().contains("trop long"), "{e}");
        assert!(e.to_string().contains("40"), "{e}");
    }

    #[test]
    fn uids_under_a_root_fill_the_length_with_random_digits() {
        for root in [
            "1.2.3",
            "1.2.826.0.1.3680043.10.543",
            &format!("1.2.{}", "3".repeat(MAX_ROOT_LEN - 4)),
        ] {
            let a = uid_under(root);
            let b = uid_under(root);
            assert!(a.starts_with(&format!("{root}.")), "{a}");
            assert!(is_valid_uid(&a), "{a}");
            assert_ne!(a, b);
            let suffix = &a[root.len() + 1..];
            assert!(!suffix.contains('.'));
            assert_eq!(
                suffix.len(),
                (MAX_UID_LEN - root.len() - 1).min(MAX_RANDOM_DIGITS)
            );
            assert!(suffix.len() >= 22);
        }
        // A short root: 36 random digits, not 64.
        assert_eq!(uid_under("1.2.3").len(), 6 + MAX_RANDOM_DIGITS);
    }

    #[test]
    fn named_uids_are_stable_valid_and_distinct() {
        for root in [None, Some("1.2.826.0.1.3680043.10.543")] {
            let a = named_uid(root, "tracking 1.2.3 1");
            assert_eq!(a, named_uid(root, "tracking 1.2.3 1"));
            assert_ne!(a, named_uid(root, "tracking 1.2.3 2"));
            assert!(is_valid_uid(&a), "{a}");
            match root {
                Some(root) => assert!(a.starts_with(&format!("{root}.")), "{a}"),
                None => assert!(a.starts_with("2.25."), "{a}"),
            }
        }
        // 2.25: a UUID of version 8 (custom) and of the RFC variant.
        let uuid: u128 = named_uid(None, "x")[5..].parse().unwrap();
        assert_eq!((uuid >> 76) & 0xF, 8);
        assert_eq!((uuid >> 62) & 0b11, 0b10);
        assert_eq!(uid_from_name("x"), named_uid(None, "x"));
    }
}
