//! Zones drawn on a slide in the browser: the vector zones of
//! `core::zone`, the one being edited, their questionnaire answers, undo
//! history and display settings. One per slide store.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use leptos::prelude::*;
use oxideviewer_core::questionnaire::{Answers, Questionnaire};
use oxideviewer_core::seg::Segment;
use oxideviewer_core::zone::{
    MultiPolygon, Polygon, Zone, ZoneHistory, difference, simplify, union,
};
use send_wrapper::SendWrapper;

/// One edit of a zone.
#[derive(Debug, Clone, PartialEq)]
pub enum ZoneOp {
    /// Brush, contour.
    Add(Polygon),
    /// Eraser, contour with Shift.
    Remove(Polygon),
}

/// Applies `op` to `zone`, then simplifies within `tolerance` (base
/// pixels; half a screen pixel at the drawing zoom).
pub fn apply_op(zone: &mut Zone, op: &ZoneOp, tolerance: f64) {
    let edited = match op {
        ZoneOp::Add(p) => union(&zone.geometry, p),
        ZoneOp::Remove(p) => difference(&zone.geometry, p),
    };
    zone.geometry = simplify(&edited, tolerance);
}

struct Inner {
    zones: RwSignal<Vec<Zone>>,
    /// UID of the zone being edited.
    active: RwSignal<Option<String>>,
    /// Questionnaire answers by zone UID.
    answers: RwSignal<BTreeMap<String, Answers>>,
    /// ANN instance the zones were loaded from or last stored as.
    sop_uid: RwSignal<Option<String>>,
    /// Series of that ANN instance, when known.
    series_uid: RwSignal<Option<String>>,
    opacity: RwSignal<f32>,
    outline: RwSignal<bool>,
    history: RefCell<ZoneHistory>,
    /// Zone UID and geometry before the stroke in progress.
    before: RefCell<Option<(String, MultiPolygon)>>,
    /// Zones created so far, to name and colour the next one.
    created: Cell<u8>,
    /// Incremented on undo/redo availability changes.
    history_version: RwSignal<u64>,
    /// What the ANN (and its SR) last stored or loaded held.
    stored: RefCell<Option<ZoneSnapshot>>,
}

/// The zones and their answers at one time, to tell whether they are
/// stored on the PACS.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneSnapshot {
    zones: Vec<Zone>,
    answers: BTreeMap<String, Answers>,
}

/// The zones of a slide; cheap to clone.
#[derive(Clone)]
pub struct ZoneLayerState(SendWrapper<Rc<Inner>>);

impl PartialEq for ZoneLayerState {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Default for ZoneLayerState {
    fn default() -> Self {
        ZoneLayerState::new()
    }
}

impl ZoneLayerState {
    pub fn new() -> ZoneLayerState {
        ZoneLayerState(SendWrapper::new(Rc::new(Inner {
            zones: RwSignal::new(Vec::new()),
            active: RwSignal::new(None),
            answers: RwSignal::new(BTreeMap::new()),
            sop_uid: RwSignal::new(None),
            series_uid: RwSignal::new(None),
            opacity: RwSignal::new(0.35),
            outline: RwSignal::new(true),
            history: RefCell::new(ZoneHistory::default()),
            before: RefCell::new(None),
            created: Cell::new(0),
            history_version: RwSignal::new(0),
            stored: RefCell::new(None),
        })))
    }

    pub fn zones(&self) -> RwSignal<Vec<Zone>> {
        self.0.zones
    }

    pub fn active(&self) -> RwSignal<Option<String>> {
        self.0.active
    }

    pub fn answers(&self) -> RwSignal<BTreeMap<String, Answers>> {
        self.0.answers
    }

    pub fn sop_uid(&self) -> RwSignal<Option<String>> {
        self.0.sop_uid
    }

    /// Series of the ANN instance the zones were loaded from or last stored
    /// as; cleared by [`ZoneLayerState::replace`].
    pub fn series_uid(&self) -> RwSignal<Option<String>> {
        self.0.series_uid
    }

    pub fn opacity(&self) -> RwSignal<f32> {
        self.0.opacity
    }

    pub fn outline(&self) -> RwSignal<bool> {
        self.0.outline
    }

    /// Adds an empty zone, made the edited one; returns its UID.
    pub fn add_zone(&self, label: &str) -> String {
        let n = self.0.created.get().saturating_add(1);
        self.0.created.set(n);
        let mut zone = Zone::new(label, Segment::new(n).color);
        if label.contains("{n}") {
            zone.label = label.replace("{n}", &n.to_string());
        }
        let uid = zone.uid.clone();
        self.0.zones.update(|z| z.push(zone));
        self.0.active.set(Some(uid.clone()));
        uid
    }

    pub fn remove_zone(&self, uid: &str) {
        self.0.zones.update(|z| z.retain(|z| z.uid != uid));
        self.0.answers.update(|a| {
            a.remove(uid);
        });
        if self.0.active.get_untracked().as_deref() == Some(uid) {
            let first = self
                .0
                .zones
                .with_untracked(|z| z.first().map(|z| z.uid.clone()));
            self.0.active.set(first);
        }
    }

    pub fn update_zone(&self, uid: &str, f: impl FnOnce(&mut Zone)) {
        self.0.zones.update(|zones| {
            if let Some(zone) = zones.iter_mut().find(|z| z.uid == uid) {
                f(zone);
            }
        });
    }

    /// The zone to draw on: the edited one if it can be edited, a new one
    /// (named from `label`, `{n}` replaced by its number) if there is none;
    /// `None` when the edited zone is hidden or locked.
    pub fn editable_zone(&self, label: &str) -> Option<String> {
        let active = self.0.active.get_untracked();
        let found = active.as_ref().and_then(|uid| {
            self.0.zones.with_untracked(|z| {
                z.iter()
                    .find(|z| &z.uid == uid)
                    .map(|z| z.visible && !z.locked)
            })
        });
        match found {
            Some(true) => active,
            Some(false) => None,
            None => Some(self.add_zone(label)),
        }
    }

    /// Starts a stroke on zone `uid`: its geometry is kept for undo.
    pub fn begin_edit(&self, uid: &str) {
        let before = self
            .0
            .zones
            .with_untracked(|z| z.iter().find(|z| z.uid == uid).map(|z| z.geometry.clone()));
        *self.0.before.borrow_mut() = before.map(|g| (uid.to_owned(), g));
    }

    /// One step of the stroke in progress.
    pub fn apply(&self, uid: &str, op: &ZoneOp, tolerance: f64) {
        self.update_zone(uid, |zone| apply_op(zone, op, tolerance));
    }

    /// Ends the stroke: recorded in the history if it changed the zone.
    pub fn end_edit(&self) {
        let Some((uid, before)) = self.0.before.borrow_mut().take() else {
            return;
        };
        let changed = self.0.zones.with_untracked(|z| {
            z.iter()
                .find(|z| z.uid == uid)
                .is_some_and(|z| z.geometry != before)
        });
        if changed {
            self.0.history.borrow_mut().record(&uid, before);
            self.0.history_version.update(|v| *v += 1);
        }
    }

    pub fn undo(&self) -> bool {
        let mut done = false;
        self.0
            .zones
            .update(|z| done = self.0.history.borrow_mut().undo(z));
        self.0.history_version.update(|v| *v += 1);
        done
    }

    pub fn redo(&self) -> bool {
        let mut done = false;
        self.0
            .zones
            .update(|z| done = self.0.history.borrow_mut().redo(z));
        self.0.history_version.update(|v| *v += 1);
        done
    }

    /// `(can undo, can redo)`. Tracked.
    pub fn can_undo_redo(&self) -> (bool, bool) {
        self.0.history_version.track();
        let history = self.0.history.borrow();
        (history.can_undo(), history.can_redo())
    }

    /// Replaces everything, e.g. with the zones of a loaded ANN.
    pub fn replace(
        &self,
        zones: Vec<Zone>,
        answers: BTreeMap<String, Answers>,
        sop_uid: Option<String>,
    ) {
        let first = zones.first().map(|z| z.uid.clone());
        let sop_uid_known = sop_uid.is_some();
        self.0.created.set(zones.len().min(250) as u8);
        *self.0.history.borrow_mut() = ZoneHistory::default();
        self.0.zones.set(zones);
        self.0.answers.set(answers);
        self.0.sop_uid.set(sop_uid);
        self.0.series_uid.set(None);
        self.0.active.set(first);
        self.0.history_version.update(|v| *v += 1);
        // Loaded from an ANN instance: what it holds is stored.
        let stored = sop_uid_known.then(|| self.snapshot());
        *self.0.stored.borrow_mut() = stored;
    }

    /// The zones and answers now. Untracked.
    pub fn snapshot(&self) -> ZoneSnapshot {
        ZoneSnapshot {
            zones: self.0.zones.get_untracked(),
            answers: self.0.answers.get_untracked(),
        }
    }

    /// `snapshot` is what the PACS now holds (ANN and SR stored, or read back).
    pub fn mark_stored(&self, snapshot: ZoneSnapshot) {
        *self.0.stored.borrow_mut() = Some(snapshot);
    }

    /// Some zone is drawn or answered and the PACS does not hold exactly
    /// that (the close alert; zones are not kept in the reading draft).
    /// Untracked.
    pub fn needs_saving(&self) -> bool {
        let now = self.snapshot();
        let worth = now.zones.iter().any(|z| !z.geometry.is_empty()) || !now.answers.is_empty();
        worth && self.0.stored.borrow().as_ref() != Some(&now)
    }

    /// Records the answers of zone `uid`; the label question names the zone,
    /// colours it and gives its codes.
    pub fn characterize(&self, uid: &str, questionnaire: &Questionnaire, answers: Answers) {
        let answers = questionnaire.normalize(&answers);
        if let Some((question, choice)) = questionnaire.label(&answers) {
            let (concept, code, color) =
                (question.concept.clone(), choice.code.clone(), choice.color);
            self.update_zone(uid, |zone| {
                zone.label = code.meaning.clone();
                zone.category = concept;
                zone.kind = code;
                if let Some(color) = color {
                    zone.color = color;
                }
            });
        }
        self.0.answers.update(|a| {
            a.insert(uid.to_owned(), answers);
        });
    }

    /// Whether the answers of zone `uid` name it through the label question
    /// of `questionnaire`: its name is then the chosen answer's and is not
    /// typed. Tracked.
    pub fn named_by_answers(&self, uid: &str, questionnaire: &Questionnaire) -> bool {
        self.0.answers.with(|a| {
            a.get(uid)
                .is_some_and(|answers| questionnaire.label(answers).is_some())
        })
    }

    /// Whether some zone has a geometry. Tracked.
    pub fn has_content(&self) -> bool {
        self.0
            .zones
            .with(|z| z.iter().any(|z| !z.geometry.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::zone::capsule;

    fn square(size: f64) -> Polygon {
        Polygon {
            exterior: vec![(0.0, 0.0), (size, 0.0), (size, size), (0.0, size)],
            holes: Vec::new(),
        }
    }

    #[test]
    fn apply_op_adds_then_removes() {
        let mut zone = Zone::new("Z", [1, 2, 3]);
        apply_op(&mut zone, &ZoneOp::Add(square(100.0)), 0.1);
        assert!((zone.geometry.area() - 10_000.0).abs() < 1e-6);
        let disc = capsule((50.0, 50.0), (50.0, 50.0), 10.0);
        apply_op(&mut zone, &ZoneOp::Remove(disc.clone()), 0.1);
        assert_eq!(zone.geometry.0[0].holes.len(), 1);
        assert!((zone.geometry.area() - (10_000.0 - disc.area())).abs() < 5.0);
    }

    #[test]
    fn apply_op_simplifies_with_the_tolerance() {
        let disc = capsule((0.0, 0.0), (0.0, 0.0), 1000.0);
        let mut fine = Zone::new("Z", [0, 0, 0]);
        apply_op(&mut fine, &ZoneOp::Add(disc.clone()), 0.01);
        let mut coarse = Zone::new("Z", [0, 0, 0]);
        apply_op(&mut coarse, &ZoneOp::Add(disc), 100.0);
        assert!(coarse.geometry.vertex_count() < fine.geometry.vertex_count());
    }

    #[test]
    fn drawn_zones_need_saving_until_stored() {
        let zones = ZoneLayerState::new();
        assert!(!zones.needs_saving(), "nothing drawn");
        let uid = zones.add_zone("Zone 1");
        assert!(!zones.needs_saving(), "an empty zone");
        zones.update_zone(&uid, |z| apply_op(z, &ZoneOp::Add(square(10.0)), 0.1));
        assert!(zones.needs_saving());
        let stored = zones.snapshot();
        zones.mark_stored(stored);
        assert!(!zones.needs_saving());
        zones.answers().update(|a| {
            a.insert(uid.clone(), Answers::default());
        });
        assert!(zones.needs_saving(), "answered since");
        zones.mark_stored(zones.snapshot());
        zones.update_zone(&uid, |z| apply_op(z, &ZoneOp::Add(square(20.0)), 0.1));
        assert!(zones.needs_saving(), "drawn since");
        // Loaded from an ANN: stored; replaced without one: not.
        let loaded = zones.zones().get_untracked();
        zones.replace(loaded.clone(), BTreeMap::new(), Some("ann".into()));
        assert!(!zones.needs_saving());
        zones.replace(loaded, BTreeMap::new(), None);
        assert!(zones.needs_saving());
    }

    #[test]
    fn the_label_answer_names_a_zone() {
        let q = Questionnaire::from_json(&serde_json::json!([{
            "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "DCM", "meaning": "Finding"},
            "isSegmentationLabel": true,
            "choices": [{"value": "1", "schemeDesignator": "L", "meaning": "Tumeur"}]
        }]))
        .unwrap();
        let zones = ZoneLayerState::new();
        let uid = zones.add_zone("Zone 1");
        assert!(!zones.named_by_answers(&uid, &q), "not characterized yet");
        let mut answers = Answers::default();
        answers
            .choices
            .insert("DCM-121071".into(), q.questions[0].choices[0].code.clone());
        zones.characterize(&uid, &q, answers);
        assert!(zones.named_by_answers(&uid, &q));
        assert_eq!(zones.zones().get_untracked()[0].label, "Tumeur");
    }
}
