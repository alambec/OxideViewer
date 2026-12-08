//! DICOM person names (VR PN): `Family^Given^Middle^Prefix^Suffix`.
//!
//! Identity providers give a display name (`Jeanne Dupont`, `DUPONT Jeanne`,
//! `Dupont, Jeanne`, an e-mail address…) when they do not give the family and
//! given names apart. Every name the viewer writes into a DICOM object (SEG
//! and ANN content creator, SR observer and verifier) goes through
//! [`dicom_person_name`], so it is always in the DICOM form.

/// Components of a PN: family, given, middle, prefix, suffix.
const COMPONENTS: usize = 5;
/// Maximum length of a PN component group.
const MAX_LENGTH: usize = 64;

/// Name prefixes (titles) recognised before a display name.
const PREFIXES: [&str; 12] = [
    "dr", "dr.", "pr", "pr.", "prof", "prof.", "m.", "mme", "mr", "mr.", "mrs", "ms",
];

/// Lower-case particles that belong to the family name that follows them
/// (`Jeanne de la Tour` → `de la Tour^Jeanne`).
const PARTICLES: [&str; 20] = [
    "de", "du", "des", "d'", "la", "le", "les", "da", "di", "del", "della", "dos", "das", "van",
    "von", "der", "den", "ter", "ten", "zu",
];

/// One PN component: separators (`^`, `=`, `\`) and control characters become
/// spaces, runs of spaces one space, no leading or trailing space.
fn component(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            '^' | '=' | '\\' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Joins components with `^`, without trailing empty components, at most
/// [`MAX_LENGTH`] characters; `None` when no component is left.
fn join(components: &[String]) -> Option<String> {
    let mut name = components
        .iter()
        .take(COMPONENTS)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("^")
        .chars()
        .take(MAX_LENGTH)
        .collect::<String>();
    name.truncate(name.trim_end_matches(['^', ' ']).len());
    name.chars().any(|c| c != '^').then_some(name)
}

/// Whether a word is written in capitals (`DUPONT`, `LE`, `GALL-MARTIN`):
/// at least one letter, no lower-case letter.
fn is_capitalised(word: &str) -> bool {
    word.chars().any(char::is_alphabetic) && !word.chars().any(char::is_lowercase)
}

/// The DICOM person name of `raw`, a name as an identity provider or a user
/// gives it; `None` when it names nobody.
///
/// - Already in PN form (`Dupont^Jeanne`): kept, its components cleaned (only
///   the alphabetic group before a `=`).
/// - `Dupont, Jeanne`: family name before the comma.
/// - An e-mail address: its local part, `jeanne.dupont` read as `Jeanne Dupont`.
/// - Words: a title (`Dr`, `Pr`…) becomes the prefix; the words in capitals
///   are the family name when others are not (`Jeanne DUPONT`, `DUPONT
///   Jeanne`), else the last word with its particles (`de`, `van`…); the
///   other words are the given names. A single word is a family name.
pub fn dicom_person_name(raw: &str) -> Option<String> {
    // Only the alphabetic component group (ideographic and phonetic ones
    // follow `=`).
    let raw = raw.split('=').next().unwrap_or_default().trim();
    if raw.contains('^') {
        let components: Vec<String> = raw.split('^').map(component).collect();
        return join(&components);
    }
    let cleaned = component(raw);
    if cleaned.is_empty() {
        return None;
    }
    if let Some((family, given)) = cleaned.split_once(',') {
        return join(&[component(family), component(given)]);
    }
    if !cleaned.contains(' ')
        && let Some((local, _domain)) = cleaned.split_once('@')
    {
        let words = component(&local.replace(['.', '_'], " "));
        return if words.contains(' ') {
            from_words(&words)
        } else {
            join(&[words])
        };
    }
    from_words(&cleaned)
}

/// PN of a display name made of words separated by spaces.
fn from_words(name: &str) -> Option<String> {
    let mut words: Vec<&str> = name.split(' ').filter(|w| !w.is_empty()).collect();
    let mut prefix = Vec::new();
    while words.len() > 1 && PREFIXES.contains(&words[0].to_lowercase().as_str()) {
        prefix.push(words.remove(0));
    }
    let prefix = prefix.join(" ");
    if words.len() == 1 {
        return join(&[words[0].to_owned(), String::new(), String::new(), prefix]);
    }
    let capitals: Vec<bool> = words.iter().map(|w| is_capitalised(w)).collect();
    // Initials (`J.`) are not family names written in capitals.
    let long_capitals =
        |i: usize| capitals[i] && words[i].chars().filter(|c| c.is_alphabetic()).count() > 1;
    let (family, given): (Vec<&str>, Vec<&str>) =
        if (0..words.len()).any(long_capitals) && capitals.iter().any(|c| !c) {
            let family = (0..words.len())
                .filter(|&i| long_capitals(i))
                .map(|i| words[i]);
            let given = (0..words.len())
                .filter(|&i| !long_capitals(i))
                .map(|i| words[i]);
            (family.collect(), given.collect())
        } else {
            let mut start = words.len() - 1;
            while start > 1 && PARTICLES.contains(&words[start - 1]) {
                start -= 1;
            }
            (words[start..].to_vec(), words[..start].to_vec())
        };
    join(&[family.join(" "), given.join(" "), String::new(), prefix])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pn(raw: &str) -> Option<String> {
        dicom_person_name(raw)
    }

    #[test]
    fn names_already_in_dicom_form_are_kept() {
        assert_eq!(pn("Dupont^Jeanne").as_deref(), Some("Dupont^Jeanne"));
        assert_eq!(
            pn("Dupont^Jeanne^^Dr^").as_deref(),
            Some("Dupont^Jeanne^^Dr")
        );
        assert_eq!(
            pn(" Dupont ^  Jeanne Marie ").as_deref(),
            Some("Dupont^Jeanne Marie")
        );
        assert_eq!(pn("UNKNOWN^^^").as_deref(), Some("UNKNOWN"));
        assert_eq!(
            pn("Yamada^Tarou=山田^太郎").as_deref(),
            Some("Yamada^Tarou")
        );
        assert_eq!(pn("A\\B^C").as_deref(), Some("A B^C"));
        assert_eq!(pn("^^^"), None);
        assert_eq!(pn("a^b^c^d^e^f").as_deref(), Some("a^b^c^d^e"));
    }

    #[test]
    fn display_names_become_family_and_given_names() {
        assert_eq!(pn("Jeanne Dupont").as_deref(), Some("Dupont^Jeanne"));
        assert_eq!(
            pn("Jean Pierre Martin").as_deref(),
            Some("Martin^Jean Pierre")
        );
        assert_eq!(pn("Jeanne DUPONT").as_deref(), Some("DUPONT^Jeanne"));
        assert_eq!(pn("DUPONT Jeanne").as_deref(), Some("DUPONT^Jeanne"));
        assert_eq!(
            pn("Jean-Pierre LE GALL").as_deref(),
            Some("LE GALL^Jean-Pierre")
        );
        assert_eq!(pn("Jeanne J. Dupont").as_deref(), Some("Dupont^Jeanne J."));
        assert_eq!(pn("Dupont, Jeanne").as_deref(), Some("Dupont^Jeanne"));
        assert_eq!(
            pn("Jeanne de la Tour").as_deref(),
            Some("de la Tour^Jeanne")
        );
        assert_eq!(
            pn("Ludwig van Beethoven").as_deref(),
            Some("van Beethoven^Ludwig")
        );
        assert_eq!(pn("Dr Jeanne Dupont").as_deref(), Some("Dupont^Jeanne^^Dr"));
        assert_eq!(
            pn("Pr. DUPONT Jeanne").as_deref(),
            Some("DUPONT^Jeanne^^Pr.")
        );
        assert_eq!(pn("jdupont").as_deref(), Some("jdupont"));
        assert_eq!(pn("Dr").as_deref(), Some("Dr"));
        assert_eq!(pn("ADMIN").as_deref(), Some("ADMIN"));
    }

    #[test]
    fn e_mail_addresses_are_read_from_their_local_part() {
        assert_eq!(pn("jeanne.dupont@chu.fr").as_deref(), Some("dupont^jeanne"));
        assert_eq!(
            pn("jeanne_de_la_tour@chu.fr").as_deref(),
            Some("de la tour^jeanne")
        );
        assert_eq!(pn("jdupont@chu.fr").as_deref(), Some("jdupont"));
    }

    #[test]
    fn names_are_cleaned_and_bounded() {
        assert_eq!(pn(""), None);
        assert_eq!(pn("  \t "), None);
        assert_eq!(pn("Jeanne\nDupont").as_deref(), Some("Dupont^Jeanne"));
        let long = format!("{} Jeanne", "X".repeat(80));
        let name = pn(&long).unwrap();
        assert_eq!(name.chars().count(), MAX_LENGTH);
        assert!(name.chars().all(|c| c == 'X'));
        // Never a separator other than `^` between components.
        for raw in ["a=b c", "Jeanne\\Dupont", "Dupont, Jeanne=x"] {
            let name = pn(raw).unwrap();
            assert!(!name.contains(['=', '\\']), "{raw} → {name}");
        }
    }
}
