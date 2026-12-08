//! Annotations of the open study, shared by viewports and the measurements panel.

use leptos::prelude::*;
use oxideviewer_core::annotation::on_plane;
use oxideviewer_core::geometry::{ImagePlane, Vec3};

pub use oxideviewer_core::annotation::Annotation;

/// Annotations of the study and the selected one. `Copy`: pass it around freely.
#[derive(Debug, Clone, Copy)]
pub struct AnnotationStore {
    pub list: RwSignal<Vec<Annotation>>,
    pub selected: RwSignal<Option<u32>>,
    next_id: StoredValue<u32>,
    /// Content of the annotations stored on the PACS (or read from it), as
    /// they were then: one edited since is unsaved again.
    saved: StoredValue<Vec<Annotation>>,
    /// Bumped by `mark_saved`, so that `unsaved` is tracked.
    saved_generation: RwSignal<u64>,
}

impl Default for AnnotationStore {
    fn default() -> Self {
        AnnotationStore::new()
    }
}

impl AnnotationStore {
    pub fn new() -> AnnotationStore {
        AnnotationStore {
            list: RwSignal::new(Vec::new()),
            selected: RwSignal::new(None),
            next_id: StoredValue::new(1),
            saved: StoredValue::new(Vec::new()),
            saved_generation: RwSignal::new(0),
        }
    }

    /// Adds an annotation (its `id` is assigned) and selects it.
    pub fn add(&self, mut annotation: Annotation) -> u32 {
        let id = self.next_id.get_value();
        self.next_id.set_value(id + 1);
        annotation.id = id;
        self.list.update(|l| l.push(annotation));
        self.selected.set(Some(id));
        id
    }

    pub fn get(&self, id: u32) -> Option<Annotation> {
        self.list
            .with_untracked(|l| l.iter().find(|a| a.id == id).cloned())
    }

    fn update(&self, id: u32, f: impl FnOnce(&mut Annotation)) {
        self.list.update(|l| {
            if let Some(a) = l.iter_mut().find(|a| a.id == id) {
                f(a);
            }
        });
    }

    pub fn set_point(&self, id: u32, index: usize, point: Vec3) {
        self.update(id, |a| {
            if let Some(p) = a.points.get_mut(index) {
                *p = point;
            }
        });
    }

    /// Moves every point of the annotation by `delta` (a freehand region
    /// dragged by its outline).
    pub fn translate(&self, id: u32, delta: Vec3) {
        self.update(id, |a| {
            for p in &mut a.points {
                *p = *p + delta;
            }
        });
    }

    pub fn rename(&self, id: u32, label: String) {
        self.update(id, |a| a.label = label);
    }

    pub fn remove(&self, id: u32) {
        self.list.update(|l| l.retain(|a| a.id != id));
        if self.selected.get_untracked() == Some(id) {
            self.selected.set(None);
        }
    }

    /// The annotations `ids` are stored as they are now.
    pub fn mark_saved(&self, ids: &[u32]) {
        let now: Vec<Annotation> = self
            .list
            .with_untracked(|l| l.iter().filter(|a| ids.contains(&a.id)).cloned().collect());
        self.saved.update_value(|saved| {
            saved.retain(|s| !now.iter().any(|a| a.id == s.id));
            saved.extend(now);
        });
        self.saved_generation.try_update(|g| *g += 1);
    }

    /// Annotations never stored, or edited since (tracked).
    pub fn unsaved(&self) -> Vec<Annotation> {
        self.saved_generation.track();
        self.list.with(|l| {
            self.saved.with_value(|saved| {
                l.iter()
                    .filter(|a| !saved.iter().any(|s| s == *a))
                    .cloned()
                    .collect()
            })
        })
    }

    pub fn has_unsaved(&self) -> bool {
        !self.unsaved().is_empty()
    }

    /// Annotations drawn on `slice` of `series_uid` (tracked); not those
    /// lying on an MPR plane of that series ([`Annotation::is_off_slice`]).
    pub fn on_slice(&self, series_uid: &str, slice: usize) -> Vec<Annotation> {
        self.list.with(|l| {
            l.iter()
                .filter(|a| a.series_uid == series_uid && a.slice == slice && !a.is_off_slice())
                .cloned()
                .collect()
        })
    }

    /// Annotations shown on image `slice` of `series_uid` (tracked): those
    /// drawn on it, then those drawn on an MPR plane of `base_series_uid`
    /// (the series it is, or was reconstructed from) coplanar with `plane`
    /// within `half_step` mm (`core::annotation::on_plane`).
    pub fn in_view(
        &self,
        series_uid: &str,
        slice: usize,
        base_series_uid: &str,
        plane: Option<&ImagePlane>,
        half_step: f64,
    ) -> Vec<Annotation> {
        self.list
            .with(|l| shown_in_view(l, series_uid, slice, base_series_uid, plane, half_step))
    }

    /// Moves annotation `id` with `f` (onto the reconstruction of its MPR
    /// plane, for instance) without making it unsaved: its stored copy
    /// moves too when it was stored as it is.
    pub fn relocate(&self, id: u32, f: impl Fn(&mut Annotation)) {
        let Some(before) = self.get(id) else {
            return;
        };
        self.saved.update_value(|saved| {
            if let Some(s) = saved.iter_mut().find(|s| s.id == id && **s == before) {
                f(s);
            }
        });
        self.update(id, f);
    }

    /// Annotations as a report stored them on the PACS, once the store
    /// succeeded: each keeps what the report wrote of it (its tracking UID
    /// and MPR plane, when given) and is stored as `reported` says; one
    /// edited since the report was made stays unsaved.
    pub fn stored(&self, reported: Vec<Annotation>) {
        for r in &reported {
            self.update(r.id, |a| {
                if r.tracking_uid.is_some() {
                    a.tracking_uid.clone_from(&r.tracking_uid);
                }
                if r.mpr_plane.is_some() {
                    a.mpr_plane.clone_from(&r.mpr_plane);
                }
            });
        }
        self.saved.update_value(|saved| {
            saved.retain(|s| !reported.iter().any(|r| r.id == s.id));
            saved.extend(reported);
        });
        self.saved_generation.try_update(|g| *g += 1);
    }

    /// Adds the annotations read from a report, stored as they are, and
    /// gives their ids (in the order of `loaded`). One whose tracking UID
    /// an annotation of the store already has (the same report, or a
    /// revision, loaded again) is not added twice: it replaces that
    /// annotation (same id) unless that one was edited since it was stored
    /// or loaded, which is kept as it is.
    pub fn add_reported(&self, loaded: Vec<Annotation>) -> Vec<u32> {
        let present: Vec<(u32, String)> = self.list.with_untracked(|l| {
            l.iter()
                .filter_map(|a| Some((a.id, a.tracking_uid.clone()?)))
                .collect()
        });
        let unsaved: Vec<u32> = untrack(|| self.unsaved()).iter().map(|a| a.id).collect();
        let mut ids = Vec::with_capacity(loaded.len());
        let mut saved = Vec::new();
        for mut a in loaded {
            let same = a
                .tracking_uid
                .as_deref()
                .and_then(|uid| present.iter().find(|(_, u)| u == uid))
                .map(|(id, _)| *id);
            match same {
                Some(id) if unsaved.contains(&id) => ids.push(id),
                Some(id) => {
                    a.id = id;
                    self.update(id, |b| *b = a);
                    ids.push(id);
                    saved.push(id);
                }
                None => {
                    let id = self.add(a);
                    ids.push(id);
                    saved.push(id);
                }
            }
        }
        self.mark_saved(&saved);
        ids
    }
}

/// [`AnnotationStore::in_view`] on a list.
pub fn shown_in_view(
    list: &[Annotation],
    series_uid: &str,
    slice: usize,
    base_series_uid: &str,
    plane: Option<&ImagePlane>,
    half_step: f64,
) -> Vec<Annotation> {
    list.iter()
        .filter(|a| is_shown_in_view(a, series_uid, slice, base_series_uid, plane, half_step))
        .cloned()
        .collect()
}

/// Whether `a` is shown on image `slice` of `series_uid` (`base_series_uid`
/// the series it is or was reconstructed from, `plane` that image's plane):
/// what the layer draws, the pointer grabs and the Delete key removes.
pub fn is_shown_in_view(
    a: &Annotation,
    series_uid: &str,
    slice: usize,
    base_series_uid: &str,
    plane: Option<&ImagePlane>,
    half_step: f64,
) -> bool {
    // A measurement drawn on an MPR plane follows its plane, not its index: the planes of a
    // base turn (BF-04), and image `slice` of a turned plane is another image.
    let drawn_on_mpr = a.mpr_plane.is_some() && a.series_uid.starts_with("mpr:");
    if a.series_uid == series_uid && !a.is_off_slice() && !drawn_on_mpr {
        return a.slice == slice;
    }
    a.unplaced.is_none()
        && a.mpr_plane
            .as_ref()
            .is_some_and(|p| p.base_series_uid == base_series_uid)
        && plane.is_some_and(|plane| on_plane(a, plane, half_step))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::annotation::{AnnotationKind, MprPlaneRef};
    use oxideviewer_core::geometry::Vec3;

    fn length(slice: usize) -> Annotation {
        Annotation {
            id: 0,
            kind: AnnotationKind::Length,
            series_uid: "s".into(),
            sop_uid: "i".into(),
            frame: 1,
            slice,
            points: vec![Vec3::default(), Vec3::new(1.0, 0.0, 0.0)],
            label: String::new(),
            ..Default::default()
        }
    }

    #[test]
    fn add_assigns_ids_and_selects() {
        let store = AnnotationStore::new();
        let a = store.add(length(0));
        let b = store.add(length(1));
        assert_ne!(a, b);
        assert_eq!(store.selected.get_untracked(), Some(b));
        assert_eq!(store.on_slice("s", 1).len(), 1);
        assert_eq!(store.on_slice("other", 1).len(), 0);
    }

    #[test]
    fn edit_rename_and_remove() {
        let store = AnnotationStore::new();
        let id = store.add(length(0));
        store.set_point(id, 1, Vec3::new(5.0, 0.0, 0.0));
        store.rename(id, "Aorte".into());
        let a = store.get(id).unwrap();
        assert_eq!(a.points[1], Vec3::new(5.0, 0.0, 0.0));
        assert_eq!(a.label, "Aorte");
        store.translate(id, Vec3::new(0.0, 2.0, 0.0));
        let a = store.get(id).unwrap();
        assert_eq!(
            a.points,
            [Vec3::new(0.0, 2.0, 0.0), Vec3::new(5.0, 2.0, 0.0)]
        );
        store.remove(id);
        assert!(store.get(id).is_none());
        assert_eq!(store.selected.get_untracked(), None);
    }
    #[test]
    fn edited_annotation_is_unsaved_again() {
        let store = AnnotationStore::new();
        let a = store.add(length(0));
        let b = store.add(length(1));
        assert_eq!(store.unsaved().len(), 2);
        store.mark_saved(&[a, b]);
        assert!(!store.has_unsaved());
        store.rename(a, "Aorte".into());
        assert_eq!(store.unsaved().len(), 1);
        assert!(store.has_unsaved());
        store.mark_saved(&[a]);
        assert!(!store.has_unsaved());
        store.remove(b);
        assert!(!store.has_unsaved(), "a removed annotation is not unsaved");
    }

    fn coronal_plane(y: f64) -> ImagePlane {
        ImagePlane {
            position: Vec3::new(-100.0, y, 100.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 0.0, -1.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        }
    }

    fn on_coronal(series_uid: &str, slice: usize, y: f64) -> Annotation {
        Annotation {
            series_uid: series_uid.into(),
            slice,
            points: vec![Vec3::new(-20.0, y, 60.0), Vec3::new(20.0, y, 60.0)],
            mpr_plane: Some(MprPlaneRef {
                base_series_uid: "s".into(),
                plane_name: "Coronal".into(),
                normal: Vec3::new(0.0, 1.0, 0.0),
                right: Vec3::new(1.0, 0.0, 0.0),
                down: Vec3::new(0.0, 0.0, -1.0),
            }),
            ..length(slice)
        }
    }

    #[test]
    fn mpr_measurements_show_on_coplanar_images() {
        let store = AnnotationStore::new();
        // Read back while the MPR of `s` was closed: off its slices.
        let off = store.add(on_coronal("s", 3, 10.0));
        // Drawn on its coronal reconstruction.
        let drawn = store.add(on_coronal("mpr:Coronal:s", 110, 12.0));
        let native = store.add(length(3));
        let ids = |list: Vec<Annotation>| list.into_iter().map(|a| a.id).collect::<Vec<_>>();
        // The native slice 3 of `s` shows its own measurement only.
        assert_eq!(ids(store.on_slice("s", 3)), [native]);
        let axial = ImagePlane {
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            ..coronal_plane(0.0)
        };
        assert_eq!(ids(store.in_view("s", 3, "s", Some(&axial), 0.5)), [native]);
        // A coronal image of the reconstruction at y = 10: the one off-slice.
        let at = |y: f64, slice: usize| {
            ids(store.in_view("mpr:Coronal:s", slice, "s", Some(&coronal_plane(y)), 0.5))
        };
        assert_eq!(at(10.0, 108), [off]);
        assert_eq!(at(12.0, 110), [drawn]);
        assert_eq!(at(11.0, 109), Vec::<u32>::new());
        // Another series with that plane coplanar (its own coronal images).
        assert_eq!(
            ids(store.in_view("t", 0, "s", Some(&coronal_plane(12.2)), 0.5)),
            [drawn]
        );
        // Not on a plane of another base.
        assert_eq!(
            ids(store.in_view("t", 0, "t", Some(&coronal_plane(12.0)), 0.5)),
            Vec::<u32>::new()
        );
    }

    /// A coronal plane at `y` turned by `deg` about the head-feet axis (+z), as a rotation in
    /// the axial view turns it.
    fn turned_coronal(y: f64, deg: f64) -> ImagePlane {
        let (s, c) = deg.to_radians().sin_cos();
        let right = Vec3::new(c, s, 0.0);
        let normal = Vec3::new(-s, c, 0.0);
        ImagePlane {
            position: normal.scale(y) - right.scale(100.0) + Vec3::new(0.0, 0.0, 100.0),
            row_cosines: right,
            col_cosines: Vec3::new(0.0, 0.0, -1.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        }
    }

    #[test]
    fn mpr_annotation_follows_its_plane_not_its_index() {
        // Drawn on image 110 of the coronal reconstruction of `s`, at y = 12.
        let drawn = on_coronal("mpr:Coronal:s", 110, 12.0);
        let shown = |slice: usize, plane: &ImagePlane| {
            is_shown_in_view(&drawn, "mpr:Coronal:s", slice, "s", Some(plane), 0.5)
        };
        assert!(shown(110, &coronal_plane(12.0)));
        // The planes turned by 30°: image 110 is another plane, the measurement is not on it.
        assert!(!shown(110, &turned_coronal(12.0, 30.0)));
        // Back at the identity it shows on its plane, whatever the index of that image.
        assert!(shown(37, &coronal_plane(12.2)));
        assert!(!shown(110, &coronal_plane(14.0)));
        // A native measurement keeps the index rule.
        let native = length(3);
        let axial = ImagePlane {
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            ..coronal_plane(0.0)
        };
        assert!(is_shown_in_view(&native, "s", 3, "s", Some(&axial), 0.5));
    }

    #[test]
    fn a_measurement_of_another_orientation_is_not_shown() {
        // Drawn on the coronal plane turned by 30° (its plane recorded with its vectors).
        let plane = turned_coronal(12.0, 30.0);
        let drawn = Annotation {
            points: vec![
                plane.pixel_to_world(80.0, 40.0),
                plane.pixel_to_world(120.0, 40.0),
            ],
            mpr_plane: Some(crate::reports::mpr_plane_ref("s", "Coronal", &plane)),
            ..on_coronal("mpr:Coronal:s", 110, 12.0)
        };
        let shown = |slice: usize, plane: &ImagePlane| {
            is_shown_in_view(&drawn, "mpr:Coronal:s", slice, "s", Some(plane), 0.5)
        };
        assert!(shown(110, &plane));
        // Not on any image of the identity's coronal plane, its own index included, nor on
        // a plane turned otherwise.
        for y in [-20.0, 0.0, 10.0, 12.0, 14.0] {
            assert!(!shown(110, &coronal_plane(y)), "y = {y}");
        }
        assert!(!shown(110, &turned_coronal(12.0, 20.0)));
        // Nor on another base's planes.
        assert!(!is_shown_in_view(
            &drawn,
            "mpr:Coronal:t",
            110,
            "t",
            Some(&plane),
            0.5
        ));
    }

    #[test]
    fn what_the_delete_key_removes_is_what_is_shown() {
        // Review of 2026-11-20: Delete compared the series and the slice
        // index, so an MPR measurement shown on a coplanar image could not
        // be deleted there, and one off the slices could be deleted from a
        // slice not showing it.
        let off = on_coronal("s", 3, 10.0);
        let axial = ImagePlane {
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            ..coronal_plane(0.0)
        };
        assert!(!is_shown_in_view(&off, "s", 3, "s", Some(&axial), 0.5));
        let drawn = on_coronal("mpr:Coronal:s", 110, 12.0);
        assert!(is_shown_in_view(
            &drawn,
            "t",
            0,
            "s",
            Some(&coronal_plane(12.2)),
            0.5
        ));
        assert!(is_shown_in_view(&length(3), "s", 3, "s", Some(&axial), 0.5));
        assert!(!is_shown_in_view(
            &length(3),
            "s",
            4,
            "s",
            Some(&axial),
            0.5
        ));
    }

    #[test]
    fn relocating_a_stored_annotation_keeps_it_stored() {
        let store = AnnotationStore::new();
        let id = store.add(on_coronal("s", 3, 10.0));
        let edited = store.add(on_coronal("s", 4, 10.0));
        store.mark_saved(&[id, edited]);
        store.rename(edited, "edited".into());
        let onto = |a: &mut Annotation| {
            a.series_uid = "mpr:Coronal:s".into();
            a.slice = 108;
        };
        store.relocate(id, onto);
        store.relocate(edited, onto);
        assert_eq!(store.get(id).unwrap().series_uid, "mpr:Coronal:s");
        // Stored as it was: still stored; edited before: still unsaved.
        let unsaved: Vec<u32> = store.unsaved().into_iter().map(|a| a.id).collect();
        assert_eq!(unsaved, [edited]);
    }

    #[test]
    fn a_stored_report_keeps_its_uids_and_an_edit_made_meanwhile() {
        let store = AnnotationStore::new();
        let id = store.add(on_coronal("s", 3, 10.0));
        let edited = store.add(length(1));
        // What the report wrote, before the store's answer.
        let reported: Vec<Annotation> = [id, edited]
            .iter()
            .map(|&i| Annotation {
                tracking_uid: Some(format!("2.25.{i}")),
                ..store.get(i).unwrap()
            })
            .collect();
        store.rename(edited, "edited during the STOW".into());
        store.stored(reported);
        let a = store.get(id).unwrap();
        assert_eq!(
            a.tracking_uid.as_deref(),
            Some(format!("2.25.{id}").as_str())
        );
        assert!(a.mpr_plane.is_some());
        assert_eq!(
            store.get(edited).unwrap().tracking_uid.as_deref(),
            Some(format!("2.25.{edited}").as_str())
        );
        let unsaved: Vec<u32> = store.unsaved().into_iter().map(|a| a.id).collect();
        assert_eq!(unsaved, [edited]);
    }

    #[test]
    fn a_report_loaded_twice_adds_its_measurements_once() {
        // Review of 2026-11-20: loading the same report twice added
        // annotations sharing a tracking UID, written twice by the next save.
        let store = AnnotationStore::new();
        let reported = |uid: &str, label: &str| Annotation {
            tracking_uid: Some(uid.into()),
            label: label.into(),
            ..length(2)
        };
        let first = store.add_reported(vec![reported("2.25.1", "a"), reported("2.25.2", "b")]);
        assert_eq!(first.len(), 2);
        assert!(!store.has_unsaved());
        // Edited since loaded: kept as it is.
        store.rename(first[1], "b edited".into());
        // The same report, revised: replaces the stored one, keeps the edit.
        let again = store.add_reported(vec![
            reported("2.25.1", "a revised"),
            reported("2.25.2", "b revised"),
            reported("2.25.3", "c"),
        ]);
        assert_eq!(&again[..2], &first[..]);
        let list = store.list.get_untracked();
        assert_eq!(list.len(), 3);
        let labels: Vec<&str> = list.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["a revised", "b edited", "c"]);
        let unsaved: Vec<u32> = store.unsaved().into_iter().map(|a| a.id).collect();
        assert_eq!(unsaved, [first[1]]);
        // Without a tracking UID, nothing to match: added.
        let without = Annotation {
            tracking_uid: None,
            ..length(2)
        };
        store.add_reported(vec![without.clone(), without]);
        assert_eq!(store.list.get_untracked().len(), 5);
    }
}
