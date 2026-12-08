//! Multi-point annotations being drawn — Cobb angle, polygon, freehand region,
//! polyline — and what the mouse, the fingers and the keyboard do to them.
//!
//! - **Cobb angle**: a first drag draws segment 1, a second drag segment 2
//!   (a drag shorter than [`MIN_SEGMENT_PX`] is dropped, the first segment
//!   stays).
//! - **Polygon, polyline**: each press adds a vertex (a drag while pressed
//!   moves it), the ghost segment follows the pointer; a double-click, Enter,
//!   a double tap or (polygon) a press on the first vertex closes the trace,
//!   Backspace removes the last vertex, Escape abandons it. A double-click
//!   presses twice: the duplicate vertex of its second press is dropped.
//! - **Freehand**: a press starts the outline, a point is taken every
//!   [`CONTOUR_STEP_PX`] of the drag, the release closes and simplifies it
//!   (`roi::simplify_ring`).
//!
//! A shape too small to mean anything (`is_degenerate`) is abandoned when it
//! closes. The trace of a cell lives in a signal of the page
//! (`pages/viewer.rs`), beside the cell's `ViewState`, so that the page's
//! keyboard handler arbitrates Backspace, Enter and Escape ([`trace_key`]);
//! the `Viewport` feeds it its pointer inputs ([`feed`]) and its fingers'
//! gestures ([`touch_inputs`]). Pure: tested natively.

use oxideviewer_core::annotation::roi::{
    FREEHAND_MAX_VERTICES, FREEHAND_TOLERANCE_PX, simplify_ring,
};
use oxideviewer_core::annotation::{
    Annotation, AnnotationKind, image_to_world, is_degenerate, world_to_image,
};
use oxideviewer_core::geometry::{ImagePlane, Vec3};

use crate::touch::Gesture;

/// Minimum pointer travel (CSS pixels) between two points of a freehand outline.
pub const CONTOUR_STEP_PX: f64 = 2.0;
/// A Cobb segment shorter than this on screen (CSS pixels) is dropped.
pub const MIN_SEGMENT_PX: f64 = 3.0;

/// Kinds drawn through a [`Trace`].
pub fn is_traced(kind: AnnotationKind) -> bool {
    matches!(
        kind,
        AnnotationKind::CobbAngle
            | AnnotationKind::PolygonRoi
            | AnnotationKind::FreehandRoi
            | AnnotationKind::Polyline
    )
}

/// Kinds placed vertex by vertex, closed by a gesture or a key.
fn by_vertex(kind: AnnotationKind) -> bool {
    matches!(kind, AnnotationKind::PolygonRoi | AnnotationKind::Polyline)
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// A multi-point annotation being drawn on one slice.
#[derive(Debug, Clone, PartialEq)]
pub struct Trace {
    /// Kind, series, instance, slice and the points placed so far (patient space).
    draft: Annotation,
    /// Plane of the slice, for image coordinates.
    plane: Option<ImagePlane>,
    /// Pointer position, while it hovers: the ghost segment.
    hover: Option<Vec3>,
    /// A press is in progress: the vertex it placed, the Cobb segment or the
    /// freehand outline it drags.
    pressed: bool,
}

/// An input of a traced tool, at a CSS position of the viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    Press((f64, f64)),
    Drag((f64, f64)),
    Release((f64, f64)),
    /// The pressed finger was taken by a two-finger gesture: what the press
    /// did is undone.
    Cancel,
    /// The pointer moves without a press.
    Hover((f64, f64)),
    /// Double-click (`double`: drops the duplicate vertex of its second
    /// press), double tap or Enter.
    Close {
        double: bool,
    },
}

/// CSS position of a patient-space point on the shown slice.
pub type ToCss<'a> = &'a dyn Fn(Vec3) -> (f64, f64);

/// Where inputs land: the slice shown and its screen mapping.
pub struct Place<'a> {
    /// Kind, series, instance, frame and slice of the annotation (its points
    /// are ignored).
    pub template: &'a Annotation,
    pub plane: Option<ImagePlane>,
    /// Patient-space point under a CSS position, and back.
    pub to_world: &'a dyn Fn((f64, f64)) -> Vec3,
    pub to_css: ToCss<'a>,
    /// Reach of a press on the first vertex (CSS pixels): wider for a finger.
    pub tolerance: f64,
}

/// What an input did to the trace.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Continue,
    Done(Box<Annotation>),
    Abandoned,
}

impl Trace {
    fn start(place: &Place, world: Vec3) -> Trace {
        let mut draft = place.template.clone();
        draft.points = if draft.kind == AnnotationKind::CobbAngle {
            vec![world, world]
        } else {
            vec![world]
        };
        Trace {
            draft,
            plane: place.plane,
            hover: Some(world),
            pressed: true,
        }
    }

    pub fn kind(&self) -> AnnotationKind {
        self.draft.kind
    }

    pub fn series_uid(&self) -> &str {
        &self.draft.series_uid
    }

    pub fn slice(&self) -> usize {
        self.draft.slice
    }

    /// Points placed so far.
    pub fn points(&self) -> &[Vec3] {
        &self.draft.points
    }

    /// A press on the first vertex would close it (a polygon of 3 vertices or more).
    pub fn closes_on_first(&self) -> bool {
        self.draft.kind == AnnotationKind::PolygonRoi && self.draft.points.len() >= 3
    }

    /// The annotation as drawn now: the vertices placed, then the pointer
    /// for a polygon or a polyline between two presses.
    pub fn preview(&self) -> Annotation {
        let mut a = self.draft.clone();
        if by_vertex(a.kind)
            && !self.pressed
            && let Some(h) = self.hover
        {
            a.points.push(h);
        }
        a
    }

    fn belongs_to(&self, template: &Annotation) -> bool {
        self.draft.kind == template.kind
            && self.draft.series_uid == template.series_uid
            && self.draft.slice == template.slice
    }

    /// The closed (or finished) annotation, or nothing if it is too small.
    fn finish(&mut self) -> Step {
        let mut a = self.draft.clone();
        if a.kind == AnnotationKind::FreehandRoi {
            let image: Vec<(f64, f64)> = a
                .points
                .iter()
                .map(|&w| world_to_image(self.plane.as_ref(), w))
                .collect();
            a.points = simplify_ring(&image, FREEHAND_TOLERANCE_PX, FREEHAND_MAX_VERTICES)
                .into_iter()
                .map(|p| image_to_world(self.plane.as_ref(), p))
                .collect();
        }
        if is_degenerate(&a, self.plane.as_ref()) {
            Step::Abandoned
        } else {
            Step::Done(Box::new(a))
        }
    }

    fn press(&mut self, world: Vec3, at: (f64, f64), place: &Place) -> Step {
        if self.pressed {
            return Step::Continue;
        }
        let n = self.draft.points.len();
        match self.draft.kind {
            AnnotationKind::PolygonRoi | AnnotationKind::Polyline => {
                if self.closes_on_first()
                    && distance((place.to_css)(self.draft.points[0]), at) <= place.tolerance
                {
                    return self.finish();
                }
                self.draft.points.push(world);
            }
            AnnotationKind::CobbAngle if n == 2 => {
                self.draft.points.extend([world, world]);
            }
            _ => return Step::Continue,
        }
        self.pressed = true;
        self.hover = Some(world);
        Step::Continue
    }

    fn drag(&mut self, world: Vec3, at: (f64, f64), place: &Place) {
        self.hover = Some(world);
        if !self.pressed {
            return;
        }
        if self.draft.kind == AnnotationKind::FreehandRoi {
            let far = self
                .draft
                .points
                .last()
                .is_none_or(|&last| distance((place.to_css)(last), at) >= CONTOUR_STEP_PX);
            if far {
                self.draft.points.push(world);
            }
        } else if let Some(last) = self.draft.points.last_mut() {
            *last = world;
        }
    }

    fn release(&mut self, world: Vec3, at: (f64, f64), place: &Place) -> Step {
        if !self.pressed {
            return Step::Continue;
        }
        self.pressed = false;
        self.hover = Some(world);
        match self.draft.kind {
            AnnotationKind::FreehandRoi => {
                self.drag_point(world, at, place);
                self.finish()
            }
            AnnotationKind::CobbAngle => {
                if let Some(last) = self.draft.points.last_mut() {
                    *last = world;
                }
                let n = self.draft.points.len();
                let (p, q) = (self.draft.points[n - 2], self.draft.points[n - 1]);
                let image = |w| world_to_image(self.plane.as_ref(), w);
                let short = distance((place.to_css)(p), (place.to_css)(q)) < MIN_SEGMENT_PX
                    || distance(image(p), image(q)) < 0.5;
                if short {
                    self.draft.points.truncate(n - 2);
                    return if self.draft.points.is_empty() {
                        Step::Abandoned
                    } else {
                        Step::Continue
                    };
                }
                if n == 4 {
                    self.finish()
                } else {
                    Step::Continue
                }
            }
            _ => {
                if let Some(last) = self.draft.points.last_mut() {
                    *last = world;
                }
                Step::Continue
            }
        }
    }

    /// The last point of a freehand outline, kept unless it repeats the previous one.
    fn drag_point(&mut self, world: Vec3, at: (f64, f64), place: &Place) {
        let repeats = self
            .draft
            .points
            .last()
            .is_some_and(|&last| distance((place.to_css)(last), at) < 0.5);
        if !repeats {
            self.draft.points.push(world);
        }
    }

    fn cancel(&mut self) -> Step {
        if !self.pressed {
            return Step::Continue;
        }
        self.pressed = false;
        match self.draft.kind {
            AnnotationKind::FreehandRoi => return Step::Abandoned,
            AnnotationKind::CobbAngle => {
                let n = self.draft.points.len();
                self.draft.points.truncate(n.saturating_sub(2));
            }
            _ => {
                self.draft.points.pop();
            }
        }
        if self.draft.points.is_empty() {
            Step::Abandoned
        } else {
            Step::Continue
        }
    }

    /// Closes a polygon or a polyline; `duplicate`: the tolerance and screen
    /// mapping of a double-click, whose second press placed a vertex onto
    /// the one of its first press.
    fn close(&mut self, duplicate: Option<(f64, ToCss)>) -> Step {
        if !by_vertex(self.draft.kind) {
            return Step::Continue;
        }
        self.pressed = false;
        let n = self.draft.points.len();
        if let Some((tolerance, to_css)) = duplicate
            && n >= 2
            && distance(
                to_css(self.draft.points[n - 1]),
                to_css(self.draft.points[n - 2]),
            ) <= tolerance
        {
            self.draft.points.pop();
        }
        self.finish()
    }

    /// Backspace: the last vertex (polygon, polyline) or segment (Cobb) is removed.
    fn remove_last(&mut self) -> Step {
        let n = self.draft.points.len();
        match self.draft.kind {
            AnnotationKind::PolygonRoi | AnnotationKind::Polyline => {
                self.draft.points.pop();
            }
            AnnotationKind::CobbAngle => {
                // While the second segment is dragged, it goes; else the first.
                self.draft.points.truncate(if n > 2 { 2 } else { 0 });
            }
            _ => return Step::Continue,
        }
        self.pressed = false;
        if self.draft.points.is_empty() {
            Step::Abandoned
        } else {
            Step::Continue
        }
    }
}

fn settle(trace: &mut Option<Trace>, step: Step) -> Option<Annotation> {
    match step {
        Step::Continue => None,
        Step::Abandoned => {
            *trace = None;
            None
        }
        Step::Done(a) => {
            *trace = None;
            Some(*a)
        }
    }
}

/// Applies a pointer input of a traced tool to the cell's trace; the
/// annotation it finished, if any. A press without a trace (or with the
/// trace of another kind, series or slice, which is dropped) starts one.
pub fn feed(trace: &mut Option<Trace>, input: Input, place: &Place) -> Option<Annotation> {
    if trace
        .as_ref()
        .is_some_and(|t| !t.belongs_to(place.template))
    {
        *trace = None;
    }
    let Some(t) = trace.as_mut() else {
        if let Input::Press(at) = input {
            *trace = Some(Trace::start(place, (place.to_world)(at)));
        }
        return None;
    };
    let step = match input {
        // A new outline on each press.
        Input::Press(at) if t.kind() == AnnotationKind::FreehandRoi && !t.pressed => {
            *t = Trace::start(place, (place.to_world)(at));
            Step::Continue
        }
        Input::Press(at) => t.press((place.to_world)(at), at, place),
        Input::Drag(at) => {
            t.drag((place.to_world)(at), at, place);
            Step::Continue
        }
        Input::Release(at) => t.release((place.to_world)(at), at, place),
        Input::Cancel => t.cancel(),
        Input::Hover(at) => {
            if !t.pressed {
                t.hover = Some((place.to_world)(at));
            }
            Step::Continue
        }
        Input::Close { double } => t.close(double.then_some((place.tolerance, place.to_css))),
    };
    settle(trace, step)
}

/// What a key does while the cell may hold a trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEffect {
    /// Backspace: the last vertex goes (the selection stays).
    RemoveVertex,
    /// Enter: the polygon or polyline is closed.
    Close,
    /// Escape: the trace is dropped.
    Abandon,
    /// The key is taken by the trace but does nothing to it (Enter during a
    /// Cobb angle, Backspace during a freehand outline).
    Ignore,
    /// Not the trace's: the page goes on (Delete deletes the selection).
    NotMine,
}

/// The page's keyboard arbitration: what `key` means with this trace.
pub fn trace_key(trace: Option<&Trace>, key: &str) -> KeyEffect {
    let Some(t) = trace else {
        return KeyEffect::NotMine;
    };
    match (key, t.kind()) {
        ("Escape", _) => KeyEffect::Abandon,
        ("Backspace", AnnotationKind::FreehandRoi) => KeyEffect::Ignore,
        ("Backspace", _) => KeyEffect::RemoveVertex,
        ("Enter", kind) if by_vertex(kind) => KeyEffect::Close,
        ("Enter", _) => KeyEffect::Ignore,
        _ => KeyEffect::NotMine,
    }
}

/// Applies a key's effect to the trace; the annotation it closed, if any.
pub fn apply_key(trace: &mut Option<Trace>, effect: KeyEffect) -> Option<Annotation> {
    let t = trace.as_mut()?;
    let step = match effect {
        KeyEffect::RemoveVertex => t.remove_last(),
        KeyEffect::Close => t.close(None),
        KeyEffect::Abandon => Step::Abandoned,
        KeyEffect::Ignore | KeyEffect::NotMine => Step::Continue,
    };
    settle(trace, step)
}

/// The trace inputs of a finger gesture (none for two-finger gestures, which
/// move the view). `multi`: fingers were added, so a press they ended is
/// cancelled, never placed — a pinch never adds a vertex. A double tap closes
/// a polygon or a polyline (the vertex of its first tap stays the last one);
/// with the other tools it is two taps.
pub fn touch_inputs(kind: AnnotationKind, gesture: Gesture, multi: bool) -> Vec<Input> {
    match gesture {
        Gesture::Start { at } => vec![Input::Press(at)],
        Gesture::Move { at } => vec![Input::Drag(at)],
        Gesture::End { .. } if multi => vec![Input::Cancel],
        Gesture::End { at } => vec![Input::Release(at)],
        Gesture::Tap { double: true, .. } if by_vertex(kind) => {
            vec![Input::Close { double: false }]
        }
        Gesture::Tap { at, .. } => vec![Input::Press(at), Input::Release(at)],
        Gesture::Transform { .. } | Gesture::Scroll(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::touch::{TouchConfig, TouchTracker};

    fn template(kind: AnnotationKind) -> Annotation {
        Annotation {
            id: 0,
            kind,
            series_uid: "s".into(),
            sop_uid: "i".into(),
            frame: 1,
            slice: 3,
            points: Vec::new(),
            label: String::new(),
            ..Default::default()
        }
    }

    /// Without geometry and with CSS pixels = image pixels: points are what
    /// they read.
    fn with_place<R>(kind: AnnotationKind, tolerance: f64, f: impl FnOnce(&Place) -> R) -> R {
        let template = template(kind);
        let to_world = |p: (f64, f64)| Vec3::new(p.0, p.1, 0.0);
        let to_css = |w: Vec3| (w.x, w.y);
        f(&Place {
            template: &template,
            plane: None,
            to_world: &to_world,
            to_css: &to_css,
            tolerance,
        })
    }

    /// Clicks (press and release at one place) of a mouse.
    fn clicks(
        trace: &mut Option<Trace>,
        kind: AnnotationKind,
        points: &[(f64, f64)],
    ) -> Option<Annotation> {
        with_place(kind, 6.0, |place| {
            let mut done = None;
            for &p in points {
                done = done.or(feed(trace, Input::Press(p), place));
                done = done.or(feed(trace, Input::Release(p), place));
            }
            done
        })
    }

    fn xy(a: &Annotation) -> Vec<(f64, f64)> {
        a.points.iter().map(|p| (p.x, p.y)).collect()
    }

    #[test]
    fn polygon_double_click_drops_the_duplicate_vertex() {
        let mut trace = None;
        let square = [(0.0, 0.0), (40.0, 0.0), (40.0, 40.0), (0.0, 40.0)];
        assert!(clicks(&mut trace, AnnotationKind::PolygonRoi, &square).is_none());
        // The second press of the double-click, a pixel away from the first.
        assert!(clicks(&mut trace, AnnotationKind::PolygonRoi, &[(1.0, 40.0)]).is_none());
        assert_eq!(trace.as_ref().unwrap().points().len(), 5);
        let done = with_place(AnnotationKind::PolygonRoi, 6.0, |place| {
            feed(&mut trace, Input::Close { double: true }, place)
        })
        .expect("closed");
        assert_eq!(xy(&done), square);
        assert_eq!(done.kind, AnnotationKind::PolygonRoi);
        assert!(trace.is_none());

        // A polyline closed by Enter keeps all its vertices.
        let mut trace = None;
        clicks(
            &mut trace,
            AnnotationKind::Polyline,
            &[(0.0, 0.0), (30.0, 0.0), (31.0, 0.0)],
        );
        let effect = trace_key(trace.as_ref(), "Enter");
        assert_eq!(effect, KeyEffect::Close);
        let done = apply_key(&mut trace, effect).expect("closed");
        assert_eq!(done.points.len(), 3);
    }

    #[test]
    fn a_press_on_the_first_vertex_closes_the_polygon() {
        let mut trace = None;
        let done = clicks(
            &mut trace,
            AnnotationKind::PolygonRoi,
            &[(0.0, 0.0), (40.0, 0.0), (40.0, 40.0), (3.0, -2.0)],
        )
        .expect("closed on its first vertex");
        assert_eq!(xy(&done), [(0.0, 0.0), (40.0, 0.0), (40.0, 40.0)]);
        // Not a polyline: the press is a vertex.
        let mut trace = None;
        clicks(
            &mut trace,
            AnnotationKind::Polyline,
            &[(0.0, 0.0), (40.0, 0.0), (40.0, 40.0), (3.0, -2.0)],
        );
        assert_eq!(trace.unwrap().points().len(), 4);
    }

    #[test]
    fn backspace_while_tracing_removes_a_vertex_not_the_selection() {
        let mut trace = None;
        clicks(
            &mut trace,
            AnnotationKind::PolygonRoi,
            &[(0.0, 0.0), (40.0, 0.0), (40.0, 40.0)],
        );
        let effect = trace_key(trace.as_ref(), "Backspace");
        assert_eq!(effect, KeyEffect::RemoveVertex);
        assert!(apply_key(&mut trace, effect).is_none());
        let t = trace.as_ref().unwrap();
        let placed: Vec<(f64, f64)> = t.points().iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(placed, [(0.0, 0.0), (40.0, 0.0)]);
        // The ghost segment still goes to the pointer.
        assert_eq!(t.preview().points.len(), 3);
        // Delete is never the trace's: it deletes the selection.
        assert_eq!(trace_key(trace.as_ref(), "Delete"), KeyEffect::NotMine);
        // Without a trace, Backspace deletes the selection as before.
        assert_eq!(trace_key(None, "Backspace"), KeyEffect::NotMine);
        // The last vertex removed, nothing is left.
        apply_key(&mut trace, KeyEffect::RemoveVertex);
        apply_key(&mut trace, KeyEffect::RemoveVertex);
        assert!(trace.is_none());
    }

    #[test]
    fn escape_abandons_the_trace() {
        for kind in [
            AnnotationKind::PolygonRoi,
            AnnotationKind::Polyline,
            AnnotationKind::CobbAngle,
            AnnotationKind::FreehandRoi,
        ] {
            let mut trace = None;
            with_place(kind, 6.0, |place| {
                feed(&mut trace, Input::Press((0.0, 0.0)), place);
                feed(&mut trace, Input::Drag((20.0, 0.0)), place);
            });
            let effect = trace_key(trace.as_ref(), "Escape");
            assert_eq!(effect, KeyEffect::Abandon, "{kind:?}");
            assert!(apply_key(&mut trace, effect).is_none());
            assert!(trace.is_none(), "{kind:?}");
        }
    }

    #[test]
    fn enter_and_backspace_on_the_other_traces() {
        let mut trace = None;
        with_place(AnnotationKind::FreehandRoi, 6.0, |place| {
            feed(&mut trace, Input::Press((0.0, 0.0)), place);
        });
        assert_eq!(trace_key(trace.as_ref(), "Backspace"), KeyEffect::Ignore);
        assert_eq!(trace_key(trace.as_ref(), "Enter"), KeyEffect::Ignore);
        assert_eq!(trace_key(trace.as_ref(), "a"), KeyEffect::NotMine);
    }

    /// A Cobb angle: two drags; the second segment follows the pointer.
    fn drag(trace: &mut Option<Trace>, from: (f64, f64), to: (f64, f64)) -> Option<Annotation> {
        with_place(AnnotationKind::CobbAngle, 6.0, |place| {
            feed(trace, Input::Press(from), place);
            feed(trace, Input::Drag(to), place);
            feed(trace, Input::Release(to), place)
        })
    }

    #[test]
    fn cobb_is_two_drags() {
        let mut trace = None;
        assert!(drag(&mut trace, (-40.0, -20.0), (40.0, 20.0)).is_none());
        assert_eq!(trace.as_ref().unwrap().points().len(), 2);
        // A click between the drags draws nothing and keeps segment 1.
        assert!(drag(&mut trace, (0.0, 50.0), (1.0, 50.0)).is_none());
        assert_eq!(trace.as_ref().unwrap().points().len(), 2);
        let done = drag(&mut trace, (-40.0, 20.0), (40.0, -20.0)).expect("second drag");
        assert_eq!(done.kind, AnnotationKind::CobbAngle);
        assert_eq!(
            xy(&done),
            [(-40.0, -20.0), (40.0, 20.0), (-40.0, 20.0), (40.0, -20.0)]
        );
        assert!(trace.is_none());
        // A first drag too short draws nothing.
        assert!(drag(&mut trace, (0.0, 0.0), (1.0, 1.0)).is_none());
        assert!(trace.is_none());
    }

    #[test]
    fn freehand_closes_on_release_and_drops_a_flat_outline() {
        let mut trace = None;
        let done = with_place(AnnotationKind::FreehandRoi, 6.0, |place| {
            feed(&mut trace, Input::Press((20.0, 0.0)), place);
            for k in 1..360 {
                let t = f64::from(k).to_radians();
                feed(
                    &mut trace,
                    Input::Drag((20.0 * t.cos(), 20.0 * t.sin())),
                    place,
                );
            }
            feed(&mut trace, Input::Release((20.0, -0.1)), place)
        })
        .expect("closed");
        assert_eq!(done.kind, AnnotationKind::FreehandRoi);
        assert!(done.points.len() >= 3 && done.points.len() <= FREEHAND_MAX_VERTICES);
        let image: Vec<(f64, f64)> = xy(&done);
        let area = oxideviewer_core::annotation::roi::closed_area_px2(&image);
        let expected = std::f64::consts::PI * 400.0;
        assert!((area - expected).abs() / expected < 0.005, "{area}");
        // A straight stroke has no area.
        let flat = with_place(AnnotationKind::FreehandRoi, 6.0, |place| {
            feed(&mut trace, Input::Press((0.0, 0.0)), place);
            feed(&mut trace, Input::Drag((30.0, 0.0)), place);
            feed(&mut trace, Input::Release((60.0, 0.0)), place)
        });
        assert!(flat.is_none());
        assert!(trace.is_none());
    }

    #[test]
    fn a_trace_of_another_slice_is_dropped_by_the_next_press() {
        let mut trace = None;
        clicks(
            &mut trace,
            AnnotationKind::Polyline,
            &[(0.0, 0.0), (10.0, 0.0)],
        );
        let mut other = template(AnnotationKind::Polyline);
        other.slice = 4;
        let to_world = |p: (f64, f64)| Vec3::new(p.0, p.1, 0.0);
        let to_css = |w: Vec3| (w.x, w.y);
        let place = Place {
            template: &other,
            plane: None,
            to_world: &to_world,
            to_css: &to_css,
            tolerance: 6.0,
        };
        feed(&mut trace, Input::Press((5.0, 5.0)), &place);
        let t = trace.unwrap();
        assert_eq!((t.slice(), t.points().len()), (4, 1));
    }

    /// The fingers' events through a tracker, then into the trace.
    struct Fingers {
        tracker: TouchTracker,
        trace: Option<Trace>,
        kind: AnnotationKind,
        done: Vec<Annotation>,
    }

    impl Fingers {
        fn new(kind: AnnotationKind) -> Self {
            Fingers {
                tracker: TouchTracker::new(TouchConfig::with_scroll(15.0)),
                trace: None,
                kind,
                done: Vec::new(),
            }
        }

        fn run(&mut self, gestures: Vec<Gesture>) {
            let multi = self.tracker.multi();
            let kind = self.kind;
            for g in gestures {
                for input in touch_inputs(kind, g, multi) {
                    let trace = &mut self.trace;
                    if let Some(a) = with_place(kind, 18.0, |place| feed(trace, input, place)) {
                        self.done.push(a);
                    }
                }
            }
        }

        fn down(&mut self, id: i32, at: (f64, f64), t: f64) {
            let g = self.tracker.down(id, at, t);
            self.run(g);
        }

        fn moved(&mut self, id: i32, at: (f64, f64), t: f64) {
            let g = self.tracker.moved(id, at, t);
            self.run(g);
        }

        fn up(&mut self, id: i32, at: (f64, f64), t: f64) {
            let g = self.tracker.up(id, at, t);
            self.run(g);
        }

        fn tap(&mut self, at: (f64, f64), t: f64) {
            self.down(1, at, t);
            self.up(1, at, t + 40.0);
        }

        fn vertices(&self) -> usize {
            self.trace.as_ref().map_or(0, |t| t.points().len())
        }
    }

    #[test]
    fn double_tap_closes_the_polygon() {
        let mut f = Fingers::new(AnnotationKind::PolygonRoi);
        f.tap((0.0, 0.0), 0.0);
        f.tap((60.0, 0.0), 1000.0);
        f.tap((60.0, 60.0), 2000.0);
        assert_eq!(f.vertices(), 3);
        // The double tap's first tap places the fourth vertex, its second closes.
        f.tap((0.0, 60.0), 3000.0);
        f.tap((2.0, 61.0), 3150.0);
        assert!(f.trace.is_none());
        assert_eq!(f.done.len(), 1);
        assert_eq!(
            xy(&f.done[0]),
            [(0.0, 0.0), (60.0, 0.0), (60.0, 60.0), (0.0, 60.0)]
        );
        // With a navigation tool a double tap stays a reset (`Viewport`):
        // only vertex tools turn it into a close.
        assert_eq!(
            touch_inputs(
                AnnotationKind::CobbAngle,
                Gesture::Tap {
                    at: (1.0, 1.0),
                    double: true
                },
                false
            ),
            [Input::Press((1.0, 1.0)), Input::Release((1.0, 1.0))]
        );
    }

    #[test]
    fn pinch_never_adds_a_vertex() {
        let mut f = Fingers::new(AnnotationKind::Polyline);
        f.tap((0.0, 0.0), 0.0);
        f.tap((80.0, 0.0), 1000.0);
        assert_eq!(f.vertices(), 2);
        // Two fingers landing together, spread apart, lifted.
        f.down(1, (100.0, 100.0), 2000.0);
        f.down(2, (140.0, 100.0), 2030.0);
        for k in 1..10 {
            let d = f64::from(k) * 6.0;
            f.moved(1, (100.0 - d, 100.0), 2030.0 + 16.0 * f64::from(k));
            f.moved(2, (140.0 + d, 100.0), 2030.0 + 16.0 * f64::from(k));
        }
        f.up(1, (46.0, 100.0), 2300.0);
        f.up(2, (194.0, 100.0), 2310.0);
        assert_eq!(f.vertices(), 2);
        // A finger held until its tool started, then joined by a second one:
        // the vertex it placed is taken back.
        f.down(1, (100.0, 100.0), 3000.0);
        f.moved(1, (100.5, 100.0), 3200.0);
        assert_eq!(f.vertices(), 3);
        f.down(2, (160.0, 100.0), 3250.0);
        f.moved(2, (200.0, 100.0), 3300.0);
        f.up(1, (100.0, 100.0), 3400.0);
        f.up(2, (200.0, 100.0), 3410.0);
        assert_eq!(f.vertices(), 2);
        assert!(f.done.is_empty());
    }
}
