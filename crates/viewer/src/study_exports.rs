//! What a save to the PACS sends when several studies are open (BF-06
//! decision 5): one batch of instances per study, each stored by its own
//! STOW on `/studies/{its study}`, one after the other; then what may be
//! marked stored (only the batches the PACS took) and the message, which
//! names each study. Pure rules, tested natively; the requests are made by
//! `pages/viewer.rs`.

use crate::i18n::trf;

/// The instances one study receives, and what is marked stored once its
/// STOW succeeds.
#[derive(Debug, Clone, PartialEq)]
pub struct StudyBatch<T> {
    pub study_uid: String,
    pub parts: Vec<Vec<u8>>,
    /// Marked stored only if this study's STOW succeeds.
    pub saved: T,
    /// What the message counts for this study (measurements, key images).
    pub count: usize,
}

/// Adds `parts`, `saved` (merged by `merge`) and `count` to the batch of
/// `study_uid` in `batches`, a new batch the first time.
pub fn add_to_batch<T>(
    batches: &mut Vec<StudyBatch<T>>,
    study_uid: &str,
    parts: Vec<Vec<u8>>,
    saved: T,
    count: usize,
    merge: impl FnOnce(&mut T, T),
) {
    match batches.iter_mut().find(|b| b.study_uid == study_uid) {
        Some(batch) => {
            batch.parts.extend(parts);
            merge(&mut batch.saved, saved);
            batch.count += count;
        }
        None => batches.push(StudyBatch {
            study_uid: study_uid.to_owned(),
            parts,
            saved,
            count,
        }),
    }
}

/// `batches` in the order of the open studies `open` (the current first),
/// a study not open last; stable otherwise.
pub fn order_batches<T>(batches: &mut [StudyBatch<T>], open: &[String]) {
    batches.sort_by_key(|b| {
        open.iter()
            .position(|s| *s == b.study_uid)
            .unwrap_or(usize::MAX)
    });
}

/// What is marked stored after the STOWs: the `saved` of each batch whose
/// result (`results[i]`, the outcome of `batches[i]`) is a success, and
/// only them.
pub fn saved_of<T>(batches: Vec<StudyBatch<T>>, results: &[Result<(), String>]) -> Vec<T> {
    batches
        .into_iter()
        .zip(results)
        .filter(|(_, r)| r.is_ok())
        .map(|(b, _)| b.saved)
        .collect()
}

/// One study's line in the message: its name, what it holds (« 3
/// mesure(s) »), and the outcome of its STOW.
#[derive(Debug, Clone, PartialEq)]
pub struct StudyOutcome {
    pub name: String,
    pub detail: String,
    pub result: Result<(), String>,
}

/// The message after storing in several studies: `all_saved(n, list)` when
/// every study took its batch (`list`: « courant (3 mesure(s)), antérieur du
/// 30/10/2025 (2 mesure(s)) »); otherwise an error naming what was stored
/// and, for each study that failed, why.
pub fn outcome_message(
    outcomes: &[StudyOutcome],
    all_saved: impl FnOnce(usize, String) -> String,
) -> Result<String, String> {
    let ok: Vec<String> = outcomes
        .iter()
        .filter(|o| o.result.is_ok())
        .map(|o| {
            trf(
                "{study} ({detail})",
                &[("study", o.name.clone()), ("detail", o.detail.clone())],
            )
        })
        .collect();
    let failed: Vec<String> = outcomes
        .iter()
        .filter_map(|o| {
            let e = o.result.as_ref().err()?;
            Some(trf(
                "{study} : {e}",
                &[("study", o.name.clone()), ("e", e.clone())],
            ))
        })
        .collect();
    if failed.is_empty() {
        return Ok(all_saved(ok.len(), ok.join(", ")));
    }
    let failed = failed.join(" ; ");
    Err(if ok.is_empty() {
        trf("Échec pour {failed}", &[("failed", failed)])
    } else {
        trf(
            "Enregistré : {ok}. Échec pour {failed}",
            &[("ok", ok.join(", ")), ("failed", failed)],
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, set_lang};

    fn batches() -> Vec<StudyBatch<Vec<u32>>> {
        let mut batches = Vec::new();
        let merge = |a: &mut Vec<u32>, b: Vec<u32>| a.extend(b);
        add_to_batch(&mut batches, "prior", vec![vec![1]], vec![4, 5], 2, merge);
        add_to_batch(&mut batches, "current", vec![vec![2]], vec![1], 1, merge);
        // A slide's ANN of the current study joins its SR.
        add_to_batch(&mut batches, "current", vec![vec![3]], vec![2, 3], 2, merge);
        batches
    }

    #[test]
    fn batches_are_one_per_study_the_current_first() {
        let mut batches = batches();
        assert_eq!(batches.len(), 2);
        order_batches(&mut batches, &["current".to_owned(), "prior".to_owned()]);
        let studies: Vec<&str> = batches.iter().map(|b| b.study_uid.as_str()).collect();
        assert_eq!(studies, ["current", "prior"]);
        assert_eq!(batches[0].parts, vec![vec![2], vec![3]]);
        assert_eq!((batches[0].count, batches[1].count), (3, 2));
        assert_eq!(batches[0].saved, [1, 2, 3]);
    }

    #[test]
    fn partial_failure_marks_only_the_saved_study() {
        set_lang(Lang::Fr);
        let mut batches = batches();
        order_batches(&mut batches, &["current".to_owned(), "prior".to_owned()]);
        let results = [Ok(()), Err("refusé (code 272)".to_owned())];
        let outcomes: Vec<StudyOutcome> = batches
            .iter()
            .zip(&results)
            .map(|(b, r)| StudyOutcome {
                name: if b.study_uid == "current" {
                    "courant".into()
                } else {
                    "antérieur du 30/10/2025".into()
                },
                detail: format!("{} mesure(s)", b.count),
                result: r.clone(),
            })
            .collect();
        // Only the current study's measurements are marked stored.
        assert_eq!(saved_of(batches.clone(), &results), vec![vec![1, 2, 3]]);
        assert_eq!(
            outcome_message(&outcomes, |n, l| format!("{n} : {l}")),
            Err("Enregistré : courant (3 mesure(s)). Échec pour antérieur du 30/10/2025 : refusé (code 272)".into())
        );
        // Every study refused: nothing marked, each failure said.
        let refused = [Err("a".to_owned()), Err("b".to_owned())];
        assert!(saved_of(batches, &refused).is_empty());
        let outcomes: Vec<StudyOutcome> = outcomes
            .into_iter()
            .zip(refused)
            .map(|(o, r)| StudyOutcome { result: r, ..o })
            .collect();
        assert_eq!(
            outcome_message(&outcomes, |n, l| format!("{n} : {l}")),
            Err("Échec pour courant : a ; antérieur du 30/10/2025 : b".into())
        );
        // All stored.
        let outcomes: Vec<StudyOutcome> = outcomes
            .into_iter()
            .map(|o| StudyOutcome {
                result: Ok(()),
                ..o
            })
            .collect();
        assert_eq!(
            outcome_message(&outcomes, |n, l| format!("{n} rapports enregistrés : {l}")),
            Ok("2 rapports enregistrés : courant (3 mesure(s)), antérieur du 30/10/2025 (2 mesure(s))".into())
        );
    }
}
