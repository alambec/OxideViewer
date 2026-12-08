//! Touch gestures of the image viewports (tablets, touch screens).
//!
//! A mouse or a pen drives the active tool at once; fingers go through a
//! [`TouchTracker`], which tells one finger from two:
//!
//! - one finger drives the active tool, but only once it has moved more than
//!   [`TouchConfig::slop_px`] or stayed down [`TouchConfig::hold_ms`]: a second
//!   finger landing just after the first (a pinch) never starts the tool;
//! - a finger lifted before that is a [`Gesture::Tap`] (the tool's press and
//!   release at the same place, e.g. a probe, a fill, a crosshair, the third
//!   point of an angle), [`Gesture::Tap::double`] when it follows another tap;
//! - two fingers pinch and pan the view ([`Gesture::Transform`]) or, when
//!   [`TouchConfig::scroll_px`] is set and they first move together vertically,
//!   scroll the slices ([`Gesture::Scroll`]) as two fingers do on a trackpad;
//!   once one mode is chosen it stays until every finger is lifted, and the
//!   fingers left after a two-finger gesture do nothing.
//!
//! Pure: positions are CSS pixels of the viewport, times milliseconds, so the
//! state machine is tested natively.

/// Thresholds of a viewport's gestures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchConfig {
    /// Distance a finger must move before its tool starts (CSS pixels).
    pub slop_px: f64,
    /// Time a still finger waits before its tool starts (ms).
    pub hold_ms: f64,
    /// Longest time between two taps of a double tap (ms).
    pub double_tap_ms: f64,
    /// Farthest distance between two taps of a double tap (CSS pixels).
    pub double_tap_px: f64,
    /// Vertical travel of two fingers per slice, `None`: two fingers only
    /// pinch and pan.
    pub scroll_px: Option<f64>,
}

impl Default for TouchConfig {
    fn default() -> Self {
        TouchConfig {
            slop_px: 8.0,
            hold_ms: 150.0,
            double_tap_ms: 350.0,
            double_tap_px: 40.0,
            scroll_px: None,
        }
    }
}

impl TouchConfig {
    /// Two fingers moved vertically together also scroll the slices.
    pub fn with_scroll(scroll_px: f64) -> Self {
        TouchConfig {
            scroll_px: Some(scroll_px),
            ..TouchConfig::default()
        }
    }
}

/// What a touch event means for the viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    /// The tool is pressed at `at` (where the finger landed).
    Start { at: (f64, f64) },
    /// The pressed tool is dragged to `at`.
    Move { at: (f64, f64) },
    /// The tool is released at `at`.
    End { at: (f64, f64) },
    /// A short touch that did not move: the tool's press and release at `at`.
    Tap { at: (f64, f64), double: bool },
    /// Two fingers: zoom by `factor` about `center`, then pan by `pan` (CSS
    /// pixels, since the previous event).
    Transform {
        center: (f64, f64),
        factor: f64,
        pan: (f64, f64),
    },
    /// Two fingers moved vertically: so many slices (positive: downwards).
    Scroll(i64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    /// Two fingers or more, not moved enough yet to choose.
    Undecided,
    Transform,
    Scroll,
}

#[derive(Debug, Clone, PartialEq)]
enum State {
    Idle,
    /// One finger down, its tool not started yet.
    Pending {
        id: i32,
        at: (f64, f64),
        since: f64,
    },
    /// One finger driving the tool.
    Tool {
        id: i32,
        last: (f64, f64),
    },
    /// Several fingers (or those left after them).
    Multi {
        mode: Mode,
        /// Centre and spread when the mode was chosen (or the fingers changed).
        origin: ((f64, f64), f64),
        /// Centre and spread at the previous event.
        last: ((f64, f64), f64),
        /// Vertical travel not yet turned into slices.
        scrolled: f64,
    },
}

/// Fingers on a viewport and the gesture they make.
#[derive(Debug, Clone)]
pub struct TouchTracker {
    config: TouchConfig,
    state: State,
    /// Fingers down: pointer id and position.
    fingers: Vec<(i32, (f64, f64))>,
    /// Time and place of the last tap, for a double tap.
    last_tap: Option<(f64, (f64, f64))>,
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

impl TouchTracker {
    pub fn new(config: TouchConfig) -> Self {
        TouchTracker {
            config,
            state: State::Idle,
            fingers: Vec::new(),
            last_tap: None,
        }
    }

    /// No finger is down.
    pub fn is_idle(&self) -> bool {
        self.fingers.is_empty()
    }

    /// A finger drives the tool.
    pub fn tool_active(&self) -> bool {
        matches!(self.state, State::Tool { .. })
    }

    /// Several fingers are (or were, for those still down) on the viewport.
    pub fn multi(&self) -> bool {
        matches!(self.state, State::Multi { .. })
    }

    /// Centre of the fingers and their mean distance to it.
    fn centroid(&self) -> ((f64, f64), f64) {
        let n = self.fingers.len().max(1) as f64;
        let (sx, sy) = self
            .fingers
            .iter()
            .fold((0.0, 0.0), |(x, y), (_, p)| (x + p.0, y + p.1));
        let c = (sx / n, sy / n);
        let spread = self
            .fingers
            .iter()
            .map(|(_, p)| distance(*p, c))
            .sum::<f64>()
            / n;
        (c, spread)
    }

    /// Restarts the references of a multi-finger gesture from the fingers
    /// down now, so adding or lifting one does not jump.
    fn rebase(&mut self) {
        let now = self.centroid();
        if let State::Multi { origin, last, .. } = &mut self.state {
            *origin = now;
            *last = now;
        }
    }

    pub fn down(&mut self, id: i32, at: (f64, f64), time: f64) -> Vec<Gesture> {
        self.fingers.retain(|(i, _)| *i != id);
        self.fingers.push((id, at));
        let mut out = Vec::new();
        match self.state {
            State::Idle => {
                self.state = State::Pending {
                    id,
                    at,
                    since: time,
                };
                return out;
            }
            // A finger driving the tool is released where it is.
            State::Tool { last, .. } => out.push(Gesture::End { at: last }),
            State::Pending { .. } | State::Multi { .. } => {}
        }
        if !matches!(self.state, State::Multi { .. }) {
            let now = self.centroid();
            self.state = State::Multi {
                mode: Mode::Undecided,
                origin: now,
                last: now,
                scrolled: 0.0,
            };
        }
        self.rebase();
        self.last_tap = None;
        out
    }

    pub fn moved(&mut self, id: i32, at: (f64, f64), time: f64) -> Vec<Gesture> {
        let Some(finger) = self.fingers.iter_mut().find(|(i, _)| *i == id) else {
            return Vec::new();
        };
        finger.1 = at;
        match self.state.clone() {
            State::Idle => Vec::new(),
            State::Pending {
                id: pid,
                at: start,
                since,
            } if pid == id => {
                if distance(start, at) >= self.config.slop_px || time - since >= self.config.hold_ms
                {
                    self.state = State::Tool { id, last: at };
                    vec![Gesture::Start { at: start }, Gesture::Move { at }]
                } else {
                    Vec::new()
                }
            }
            State::Tool { id: tid, .. } if tid == id => {
                self.state = State::Tool { id, last: at };
                vec![Gesture::Move { at }]
            }
            State::Pending { .. } | State::Tool { .. } => Vec::new(),
            State::Multi { .. } if self.fingers.len() < 2 => Vec::new(),
            State::Multi {
                mode,
                origin,
                last,
                scrolled,
            } => self.multi_moved(mode, origin, last, scrolled),
        }
    }

    fn multi_moved(
        &mut self,
        mut mode: Mode,
        origin: ((f64, f64), f64),
        last: ((f64, f64), f64),
        mut scrolled: f64,
    ) -> Vec<Gesture> {
        let now = self.centroid();
        if mode == Mode::Undecided {
            let travel = (now.0.0 - origin.0.0, now.0.1 - origin.0.1);
            let shift = travel.0.hypot(travel.1);
            let stretch = (now.1 - origin.1).abs();
            if shift.max(stretch) < self.config.slop_px {
                return Vec::new();
            }
            // Fingers moving together vertically scroll; a pinch or a
            // sideways move is a transform.
            mode = if self.config.scroll_px.is_some()
                && stretch < 0.5 * shift
                && travel.1.abs() > travel.0.abs()
            {
                Mode::Scroll
            } else {
                Mode::Transform
            };
        }
        let mut out = Vec::new();
        match mode {
            Mode::Transform => {
                let factor = if last.1 > 1.0 && now.1 > 1.0 {
                    now.1 / last.1
                } else {
                    1.0
                };
                out.push(Gesture::Transform {
                    center: last.0,
                    factor,
                    pan: (now.0.0 - last.0.0, now.0.1 - last.0.1),
                });
            }
            Mode::Scroll => {
                let step = self.config.scroll_px.unwrap_or(f64::INFINITY);
                scrolled += now.0.1 - last.0.1;
                let steps = (scrolled / step).trunc();
                if steps != 0.0 {
                    scrolled -= steps * step;
                    out.push(Gesture::Scroll(steps as i64));
                }
            }
            Mode::Undecided => {}
        }
        self.state = State::Multi {
            mode,
            origin,
            last: now,
            scrolled,
        };
        out
    }

    pub fn up(&mut self, id: i32, at: (f64, f64), time: f64) -> Vec<Gesture> {
        self.release(id, Some(at), time)
    }

    /// The browser took the finger (a system gesture): its tool is released,
    /// a pending touch is not a tap.
    pub fn cancel(&mut self, id: i32, time: f64) -> Vec<Gesture> {
        self.release(id, None, time)
    }

    fn release(&mut self, id: i32, at: Option<(f64, f64)>, time: f64) -> Vec<Gesture> {
        let Some(index) = self.fingers.iter().position(|(i, _)| *i == id) else {
            return Vec::new();
        };
        let (_, position) = self.fingers.remove(index);
        let mut out = Vec::new();
        match self.state.clone() {
            State::Pending {
                id: pid, at: start, ..
            } if pid == id => {
                self.state = State::Idle;
                if at.is_some() {
                    let double = self.last_tap.is_some_and(|(t, p)| {
                        time - t <= self.config.double_tap_ms
                            && distance(p, start) <= self.config.double_tap_px
                    });
                    self.last_tap = (!double).then_some((time, start));
                    out.push(Gesture::Tap { at: start, double });
                }
            }
            State::Tool { id: tid, .. } if tid == id => {
                self.state = State::Idle;
                self.last_tap = None;
                out.push(Gesture::End {
                    at: at.unwrap_or(position),
                });
            }
            State::Multi { .. } => {
                if self.fingers.is_empty() {
                    self.state = State::Idle;
                } else {
                    self.rebase();
                }
            }
            State::Idle | State::Pending { .. } | State::Tool { .. } => {}
        }
        if self.fingers.is_empty() {
            self.state = State::Idle;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> TouchTracker {
        TouchTracker::new(TouchConfig::with_scroll(10.0))
    }

    /// Zoom factor and pan of a run of transforms.
    fn transform(gestures: impl Iterator<Item = Gesture>) -> (f64, (f64, f64)) {
        gestures.fold((1.0, (0.0, 0.0)), |(zoom, total), g| match g {
            Gesture::Transform { factor, pan, .. } => {
                (zoom * factor, (total.0 + pan.0, total.1 + pan.1))
            }
            other => panic!("unexpected {other:?}"),
        })
    }

    #[test]
    fn a_still_short_touch_is_a_tap_and_two_quick_ones_a_double_tap() {
        let mut t = tracker();
        assert!(t.down(1, (50.0, 50.0), 0.0).is_empty());
        assert!(t.moved(1, (52.0, 51.0), 40.0).is_empty());
        assert_eq!(
            t.up(1, (52.0, 51.0), 80.0),
            vec![Gesture::Tap {
                at: (50.0, 50.0),
                double: false
            }]
        );
        assert!(t.is_idle());
        t.down(2, (60.0, 55.0), 250.0);
        assert_eq!(
            t.up(2, (60.0, 55.0), 300.0),
            vec![Gesture::Tap {
                at: (60.0, 55.0),
                double: true
            }]
        );
        // A third tap starts a new pair.
        t.down(3, (60.0, 55.0), 400.0);
        assert_eq!(
            t.up(3, (60.0, 55.0), 450.0),
            vec![Gesture::Tap {
                at: (60.0, 55.0),
                double: false
            }]
        );
    }

    #[test]
    fn taps_too_late_or_too_far_apart_are_not_a_double_tap() {
        let mut t = tracker();
        t.down(1, (50.0, 50.0), 0.0);
        t.up(1, (50.0, 50.0), 50.0);
        t.down(2, (50.0, 50.0), 600.0);
        assert!(matches!(
            t.up(2, (50.0, 50.0), 650.0)[0],
            Gesture::Tap { double: false, .. }
        ));
        t.down(3, (200.0, 50.0), 700.0);
        assert!(matches!(
            t.up(3, (200.0, 50.0), 750.0)[0],
            Gesture::Tap { double: false, .. }
        ));
    }

    #[test]
    fn one_finger_starts_the_tool_from_where_it_landed_once_it_moved() {
        let mut t = tracker();
        t.down(1, (10.0, 10.0), 0.0);
        assert!(t.moved(1, (13.0, 10.0), 10.0).is_empty());
        assert_eq!(
            t.moved(1, (20.0, 10.0), 20.0),
            vec![
                Gesture::Start { at: (10.0, 10.0) },
                Gesture::Move { at: (20.0, 10.0) }
            ]
        );
        assert!(t.tool_active());
        assert_eq!(
            t.moved(1, (30.0, 12.0), 30.0),
            vec![Gesture::Move { at: (30.0, 12.0) }]
        );
        assert_eq!(
            t.up(1, (31.0, 12.0), 40.0),
            vec![Gesture::End { at: (31.0, 12.0) }]
        );
        assert!(t.is_idle());
    }

    #[test]
    fn a_finger_held_still_starts_the_tool_after_the_hold_time() {
        let mut t = tracker();
        t.down(1, (10.0, 10.0), 0.0);
        assert!(t.moved(1, (11.0, 10.0), 100.0).is_empty());
        assert_eq!(
            t.moved(1, (11.0, 11.0), 160.0),
            vec![
                Gesture::Start { at: (10.0, 10.0) },
                Gesture::Move { at: (11.0, 11.0) }
            ]
        );
    }

    #[test]
    fn a_second_finger_before_the_tool_starts_never_starts_it() {
        let mut t = tracker();
        t.down(1, (100.0, 100.0), 0.0);
        assert!(t.down(2, (200.0, 100.0), 30.0).is_empty());
        assert!(t.multi());
        // Pinch out about the same centre: the spread doubles.
        let (zoom, pan) = transform(t.moved(1, (50.0, 100.0), 40.0).into_iter().chain(t.moved(
            2,
            (250.0, 100.0),
            50.0,
        )));
        assert!((zoom - 2.0).abs() < 1e-9, "zoom {zoom}");
        assert!(pan.0.abs() < 1e-9 && pan.1.abs() < 1e-9, "pan {pan:?}");
        // The finger left after the pinch does nothing, nor any tap.
        assert!(t.up(2, (250.0, 100.0), 60.0).is_empty());
        assert!(t.moved(1, (10.0, 300.0), 70.0).is_empty());
        assert!(t.up(1, (10.0, 300.0), 80.0).is_empty());
        assert!(t.is_idle());
    }

    #[test]
    fn a_second_finger_releases_the_running_tool() {
        let mut t = tracker();
        t.down(1, (0.0, 0.0), 0.0);
        t.moved(1, (20.0, 0.0), 10.0);
        assert_eq!(
            t.down(2, (100.0, 0.0), 20.0),
            vec![Gesture::End { at: (20.0, 0.0) }]
        );
        assert!(t.up(1, (20.0, 0.0), 30.0).is_empty());
    }

    #[test]
    fn two_fingers_moved_together_sideways_pan_and_vertically_scroll() {
        let mut t = tracker();
        t.down(1, (100.0, 100.0), 0.0);
        t.down(2, (140.0, 100.0), 0.0);
        // One finger's event comes before the other's: the product of the
        // factors and the sum of the pans are what count.
        let (zoom, pan) = transform(t.moved(1, (120.0, 100.0), 10.0).into_iter().chain(t.moved(
            2,
            (160.0, 100.0),
            10.0,
        )));
        assert!((zoom - 1.0).abs() < 1e-9, "zoom {zoom}");
        assert!(
            (pan.0 - 20.0).abs() < 1e-9 && pan.1.abs() < 1e-9,
            "pan {pan:?}"
        );

        let mut t = tracker();
        t.down(1, (100.0, 100.0), 0.0);
        t.down(2, (140.0, 100.0), 0.0);
        let mut slices = 0;
        for y in [104.0, 112.0, 120.0, 135.0] {
            for g in t
                .moved(1, (100.0, y), 10.0)
                .into_iter()
                .chain(t.moved(2, (140.0, y), 10.0))
            {
                match g {
                    Gesture::Scroll(n) => slices += n,
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        // 35 px of travel, 10 px per slice; the first 8 px choose the mode.
        assert_eq!(slices, 3);
        // Upwards: back.
        let back: i64 = t
            .moved(1, (100.0, 100.0), 20.0)
            .into_iter()
            .chain(t.moved(2, (140.0, 100.0), 20.0))
            .map(|g| match g {
                Gesture::Scroll(n) => n,
                other => panic!("unexpected {other:?}"),
            })
            .sum();
        assert_eq!(back, -3);
    }

    #[test]
    fn without_scroll_two_fingers_moved_vertically_pan() {
        let mut t = TouchTracker::new(TouchConfig::default());
        t.down(1, (100.0, 100.0), 0.0);
        t.down(2, (140.0, 100.0), 0.0);
        t.moved(1, (100.0, 130.0), 10.0);
        let out = t.moved(2, (140.0, 130.0), 10.0);
        assert!(matches!(out[..], [Gesture::Transform { .. }]));
    }

    #[test]
    fn the_transform_zooms_about_the_previous_centre() {
        let mut t = TouchTracker::new(TouchConfig::default());
        t.down(1, (0.0, 0.0), 0.0);
        t.down(2, (100.0, 0.0), 0.0);
        let out = t.moved(2, (200.0, 0.0), 10.0);
        let [
            Gesture::Transform {
                center,
                factor,
                pan,
            },
        ] = out[..]
        else {
            panic!("{out:?}");
        };
        assert_eq!(center, (50.0, 0.0));
        assert!((factor - 2.0).abs() < 1e-9);
        assert_eq!(pan, (50.0, 0.0));
    }

    #[test]
    fn a_cancelled_touch_is_no_tap_and_releases_the_tool() {
        let mut t = tracker();
        t.down(1, (0.0, 0.0), 0.0);
        assert!(t.cancel(1, 10.0).is_empty());
        t.down(2, (0.0, 0.0), 20.0);
        t.moved(2, (30.0, 0.0), 30.0);
        assert_eq!(t.cancel(2, 40.0), vec![Gesture::End { at: (30.0, 0.0) }]);
        assert!(t.is_idle());
    }

    #[test]
    fn unknown_fingers_are_ignored() {
        let mut t = tracker();
        assert!(t.moved(7, (0.0, 0.0), 0.0).is_empty());
        assert!(t.up(7, (0.0, 0.0), 0.0).is_empty());
        assert!(t.is_idle());
    }
}
