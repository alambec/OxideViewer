//! Comparison of a series with its prior and slices of two studies kept in
//! step (BF-06, EF-06.2): which study « Comparer » looks in, which cells
//! « Synchroniser ici » links (`core::comparison::SyncLink`: a translation
//! the reader sets, never a registration), when the menu says why two cells
//! do not follow each other, which links a change of the cells breaks, and
//! the offset each linked cell shows. Pure and tested natively; the
//! workspace (`pages/viewer.rs`) keeps the links in a `RwSignal<Vec<SyncLink>>`.

use oxideviewer_core::comparison::{SlicePlace, SyncLink};
use oxideviewer_core::reference::are_parallel;
use oxideviewer_core::study::SeriesSummary;

use crate::i18n::{Lang, translate};
use crate::segment_metrics::number_text;

/// What the links weigh of a visible cell showing an acquired stack (never
/// an MPR plane: the crosshair relates those).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkCell {
    pub series: String,
    /// Its study among the open ones.
    pub study: Option<String>,
    /// Frame of Reference UID of its images, when they give one.
    pub frame: Option<String>,
    /// The slice it shows, `None` without geometry.
    pub place: Option<SlicePlace>,
}

/// The same known frame of reference: the slice synchronisation relates
/// such cells by itself, whatever their studies.
fn common_frame(a: &LinkCell, b: &LinkCell) -> bool {
    matches!((&a.frame, &b.frame), (Some(x), Some(y)) if x == y && !x.trim().is_empty())
}

/// Whether cells `a` and `b` follow each other only once linked: two series
/// of two studies, without a common frame of reference, whose images are
/// parallel.
pub fn needs_link(a: &LinkCell, b: &LinkCell) -> bool {
    a.series != b.series
        && a.study.is_some()
        && b.study.is_some()
        && a.study != b.study
        && !common_frame(a, b)
        && match (a.place, b.place) {
            (Some(p), Some(q)) => are_parallel(p.normal, q.normal),
            _ => false,
        }
}

/// The link between series `a` and `b`, either way round.
pub fn linked<'a>(links: &'a [SyncLink], a: &str, b: &str) -> Option<&'a SyncLink> {
    links
        .iter()
        .find(|l| (l.a == a && l.b == b) || (l.a == b && l.b == a))
}

/// « Synchroniser ici »: the active cell linked with each other visible cell
/// that needs a link, at the slices they show (offset = centre of the
/// active cell's slice minus the other's).
pub fn links_here(active: &LinkCell, others: &[LinkCell]) -> Vec<SyncLink> {
    let Some(at) = active.place else {
        return Vec::new();
    };
    others
        .iter()
        .filter(|other| needs_link(active, other))
        .filter_map(|other| SyncLink::new(&active.series, at, &other.series, other.place?))
        .collect()
}

/// `links` with `made` in place of the links between the same two series.
pub fn with_links(links: &[SyncLink], made: Vec<SyncLink>) -> Vec<SyncLink> {
    let mut out: Vec<SyncLink> = links
        .iter()
        .filter(|l| !made.iter().any(|m| l.involves(&m.a) && l.involves(&m.b)))
        .cloned()
        .collect();
    out.extend(made);
    out
}

/// `links` without those of `series` (« Délier »).
pub fn without(links: &[SyncLink], series: &str) -> Vec<SyncLink> {
    links
        .iter()
        .filter(|l| !l.involves(series))
        .cloned()
        .collect()
}

/// Whether the active cell faces a visible cell that needs a link and has
/// none: the synchronisation menu says why they do not follow each other.
pub fn unlinked_frames(active: &LinkCell, others: &[LinkCell], links: &[SyncLink]) -> bool {
    others.iter().any(|other| {
        needs_link(active, other) && linked(links, &active.series, &other.series).is_none()
    })
}

/// The links kept while `assigned` are the series of the cells (MPR, 3D or
/// video prefixes removed): a series no cell shows any more (its cell given
/// another series, its study closed) takes its links with it. Whether one
/// went.
pub fn retain_assigned(links: &mut Vec<SyncLink>, assigned: &[&str]) -> bool {
    let before = links.len();
    links.retain(|l| assigned.contains(&l.a.as_str()) && assigned.contains(&l.b.as_str()));
    links.len() != before
}

/// Series `series` moved alone (Shift + wheel) to `place`: each of its links
/// made again from there and the slice its other series shows
/// (`partner_place`), which sets their new offsets; the order of the link's
/// two series is kept. A link whose other side shows no slice stays.
pub fn refit(
    links: &[SyncLink],
    series: &str,
    place: SlicePlace,
    partner_place: impl Fn(&str) -> Option<SlicePlace>,
) -> Vec<SyncLink> {
    links
        .iter()
        .map(|link| {
            let Some(other) = link.other(series) else {
                return link.clone();
            };
            let Some(there) = partner_place(other) else {
                return link.clone();
            };
            let made = if link.a == series {
                SyncLink::new(&link.a, place, &link.b, there)
            } else {
                SyncLink::new(&link.a, there, &link.b, place)
            };
            made.unwrap_or_else(|| link.clone())
        })
        .collect()
}

/// The offset a cell of `series` shows for `link`, in mm: its slice's centre
/// minus that of the other series, along its normal turned to the positive
/// side of its main patient axis (so the two cells show opposite signs even
/// when one series' normal points the other way: « −40,0 mm » on the current
/// study's cell when the prior's same anatomy lies 40 mm higher).
pub fn offset_seen_from(
    link: &SyncLink,
    series: &str,
    normal: oxideviewer_core::geometry::Vec3,
) -> f64 {
    let along = link.offset_along(towards_positive_axis(normal));
    if series == link.b { -along } else { along }
}

/// `normal`, or its opposite, so that its largest component is positive:
/// the same vector for two parallel or anti-parallel normals.
fn towards_positive_axis(
    normal: oxideviewer_core::geometry::Vec3,
) -> oxideviewer_core::geometry::Vec3 {
    let main = [normal.x, normal.y, normal.z]
        .into_iter()
        .fold(0.0_f64, |m, c| if c.abs() > m.abs() { c } else { m });
    if main < 0.0 {
        normal.scale(-1.0)
    } else {
        normal
    }
}

/// « Lié · décalage −40,0 mm »: one decimal as `lang` writes it, a true
/// minus sign, a plus sign above zero.
pub fn offset_text(mm: f64, lang: Lang) -> String {
    let number = number_text(mm, 1, false, lang);
    let signed = match number.strip_prefix('-') {
        Some(rest) => format!("\u{2212}{rest}"),
        None if number.chars().any(|c| c.is_ascii_digit() && c != '0') => format!("+{number}"),
        None => number,
    };
    translate(lang, "Lié · décalage {mm} mm").replace("{mm}", &signed)
}

/// The studies « Comparer » offers for a series of `left_study`: the other
/// open studies (`open`, the current one first, then the most recent
/// first), so the most recent prior for a series of the current study.
pub fn compare_studies(open: &[String], left_study: Option<&str>) -> Vec<String> {
    open.iter()
        .filter(|uid| Some(uid.as_str()) != left_study)
        .cloned()
        .collect()
}

/// The study compared with: `chosen` while it is offered, else the first
/// offered.
pub fn compare_target(offered: &[String], chosen: Option<&str>) -> Option<String> {
    chosen
        .filter(|c| offered.iter().any(|o| o == c))
        .map(str::to_owned)
        .or_else(|| offered.first().cloned())
}

/// The series of `list` whose modality is that of `left` (padding and case
/// aside): the candidates whose stacks `match_series` needs.
pub fn same_modality(left: &SeriesSummary, list: &[SeriesSummary]) -> Vec<SeriesSummary> {
    let modality = left.modality.trim();
    if modality.is_empty() {
        return Vec::new();
    }
    list.iter()
        .filter(|s| s.modality.trim().eq_ignore_ascii_case(modality))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::geometry::Vec3;

    const Z: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 1.0,
    };

    fn cell(series: &str, study: &str, frame: Option<&str>, z: f64, normal: Vec3) -> LinkCell {
        LinkCell {
            series: series.into(),
            study: Some(study.into()),
            frame: frame.map(str::to_owned),
            place: Some(SlicePlace {
                centre: Vec3 { x: 0.0, y: 0.0, z },
                normal,
            }),
        }
    }

    const X: Vec3 = Vec3 {
        x: 1.0,
        y: 0.0,
        z: 0.0,
    };

    #[test]
    fn sync_here_links_parallel_cells_of_other_studies_without_a_common_frame() {
        let current = cell("a", "current", Some("F"), 64.0, Z);
        let others = [
            // The prior, shifted 40 mm higher: linked.
            cell("b", "prior", Some("G"), 104.0, Z),
            // Same frame of reference: follows by itself.
            cell("c", "prior", Some("F"), 64.0, Z),
            // Same study: never linked.
            cell("d", "current", Some("H"), 0.0, Z),
            // Not parallel.
            cell("e", "prior", Some("G"), 0.0, X),
            // No geometry.
            LinkCell {
                place: None,
                ..cell("f", "prior", None, 0.0, Z)
            },
            // No frame on one side: not a common one.
            cell("g", "prior", None, 10.0, Z),
        ];
        let links = links_here(&current, &others);
        assert_eq!(links.len(), 2);
        assert_eq!((links[0].a.as_str(), links[0].b.as_str()), ("a", "b"));
        assert!((links[0].offset_along(Z) + 40.0).abs() < 1e-9);
        assert_eq!(links[1].b, "g");
        assert!(unlinked_frames(&current, &others, &[]));
        assert!(!unlinked_frames(&current, &others, &links));
        // Only « c » aside: nothing to say, nothing to link.
        assert!(links_here(&current, &others[1..2]).is_empty());
        assert!(!unlinked_frames(&current, &others[1..4], &[]));
    }

    #[test]
    fn linking_again_replaces_the_link_of_the_same_pair() {
        let first = links_here(
            &cell("a", "current", Some("F"), 64.0, Z),
            &[cell("b", "prior", Some("G"), 104.0, Z)],
        );
        let again = links_here(
            &cell("b", "prior", Some("G"), 110.0, Z),
            &[cell("a", "current", Some("F"), 64.0, Z)],
        );
        let links = with_links(&first, again);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].a, "b");
        assert!((links[0].offset_along(Z) - 46.0).abs() < 1e-9);
        assert!(linked(&links, "a", "b").is_some());
        assert!(without(&links, "a").is_empty());
    }

    #[test]
    fn moving_one_side_alone_sets_the_new_offset() {
        let links = links_here(
            &cell("a", "current", Some("F"), 64.0, Z),
            &[cell("b", "prior", Some("G"), 104.0, Z)],
        );
        let place = |z| SlicePlace {
            centre: Vec3 { x: 0.0, y: 0.0, z },
            normal: Z,
        };
        // « b » two slices up: the offset grows by 4 mm the other way.
        let moved = refit(&links, "b", place(108.0), |s| {
            (s == "a").then(|| place(64.0))
        });
        assert_eq!((moved[0].a.as_str(), moved[0].b.as_str()), ("a", "b"));
        assert!((moved[0].offset_along(Z) + 44.0).abs() < 1e-9);
        // Seen from each cell: opposite signs.
        assert!((offset_seen_from(&moved[0], "a", Z) + 44.0).abs() < 1e-9);
        assert!((offset_seen_from(&moved[0], "b", Z) - 44.0).abs() < 1e-9);
        // The other side showing nothing: kept.
        assert_eq!(refit(&links, "b", place(108.0), |_| None), links);
    }

    #[test]
    fn anti_parallel_cells_show_opposite_offsets() {
        let down = Vec3 {
            x: 0.0,
            y: 0.0,
            z: -1.0,
        };
        let links = links_here(
            &cell("a", "current", Some("F"), 64.0, Z),
            &[cell("b", "prior", Some("G"), 104.0, down)],
        );
        assert_eq!(links.len(), 1);
        // Each cell passes its own normal; the prior's points down.
        assert!((offset_seen_from(&links[0], "a", Z) + 40.0).abs() < 1e-9);
        assert!((offset_seen_from(&links[0], "b", down) - 40.0).abs() < 1e-9);
        // A normal pointing down alone reads as one pointing up.
        assert!((offset_seen_from(&links[0], "a", down) + 40.0).abs() < 1e-9);
    }

    #[test]
    fn a_series_leaving_the_cells_breaks_its_links() {
        let mut links = links_here(
            &cell("a", "current", Some("F"), 64.0, Z),
            &[cell("b", "prior", Some("G"), 104.0, Z)],
        );
        assert!(!retain_assigned(&mut links, &["a", "b", "c"]));
        assert_eq!(links.len(), 1);
        assert!(retain_assigned(&mut links, &["a", "c"]));
        assert!(links.is_empty());
    }

    #[test]
    fn the_offset_is_written_in_the_language() {
        assert_eq!(
            offset_text(-40.0, Lang::Fr),
            "Lié · décalage \u{2212}40,0 mm"
        );
        assert_eq!(offset_text(12.34, Lang::En), "Linked · offset +12.3 mm");
        assert_eq!(offset_text(-0.01, Lang::De), "Verknüpft · Versatz 0,0 mm");
    }

    fn series(uid: &str, modality: &str) -> SeriesSummary {
        SeriesSummary {
            series_uid: uid.into(),
            modality: modality.into(),
            ..SeriesSummary::default()
        }
    }

    #[test]
    fn compare_looks_in_the_most_recent_other_study_unless_one_is_chosen() {
        let open = ["current".to_owned(), "p2025".to_owned(), "p2024".to_owned()];
        let offered = compare_studies(&open, Some("current"));
        assert_eq!(offered, ["p2025", "p2024"]);
        assert_eq!(compare_target(&offered, None).as_deref(), Some("p2025"));
        assert_eq!(
            compare_target(&offered, Some("p2024")).as_deref(),
            Some("p2024")
        );
        // A choice no longer offered (closed, or the left series' own study).
        assert_eq!(
            compare_target(&offered, Some("current")).as_deref(),
            Some("p2025")
        );
        // A prior's series compares with the current study first.
        assert_eq!(compare_studies(&open, Some("p2025")), ["current", "p2024"]);
        assert_eq!(compare_target(&[], None), None);
        let list = [
            series("1", "CT"),
            series("2", "ct "),
            series("3", "MR"),
            series("4", "SEG"),
        ];
        let same: Vec<String> = same_modality(&series("x", "CT"), &list)
            .into_iter()
            .map(|s| s.series_uid)
            .collect();
        assert_eq!(same, ["1", "2"]);
        assert!(same_modality(&series("x", ""), &list).is_empty());
    }
}
