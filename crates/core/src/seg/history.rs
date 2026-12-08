//! Undo/redo of segmentation edits, as slice snapshots (one slice per
//! stroke, several for operations such as interpolation) or voxel changes
//! (strokes in reconstructed MPR planes), or sparse changes over several
//! slices made elsewhere and recorded at once ([`MultiSliceEdit`]: the
//! refinement tools of `seg::morph`, possibly computed in a worker).

use serde::{Deserialize, Serialize};

use super::model::Labelmap;

/// Edits kept for undo.
pub const MAX_DEPTH: usize = 50;

/// One slice before and after an edit.
#[derive(Debug, Clone)]
struct SliceEdit {
    slice: usize,
    before: Vec<u8>,
    after: Vec<u8>,
}

/// One voxel before and after an edit (edits made outside the slices, e.g.
/// in a reconstructed MPR plane, which crosses every slice).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoxelChange {
    pub col: usize,
    pub row: usize,
    pub slice: usize,
    pub before: u8,
    pub after: u8,
}

/// The changed pixels of one slice, before and after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SliceChanges {
    slice: usize,
    /// `row × cols + col` of each changed pixel, increasing.
    pixels: Vec<u32>,
    before: Vec<u8>,
    after: Vec<u8>,
}

/// Changes of a labelmap over several slices, kept pixel by pixel (6 bytes
/// a changed voxel): one entry of [`History`] however many slices it
/// touches. Made by `seg::morph`, applied with [`MultiSliceEdit::apply`]
/// (after [`MultiSliceEdit::applies_to`] when it was computed on a copy, in
/// a worker) then recorded with [`History::record`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiSliceEdit {
    cols: usize,
    rows: usize,
    slices: usize,
    changes: Vec<SliceChanges>,
}

impl MultiSliceEdit {
    /// An empty edit of a labelmap of these dimensions.
    pub fn new(cols: usize, rows: usize, slices: usize) -> MultiSliceEdit {
        MultiSliceEdit {
            cols,
            rows,
            slices,
            changes: Vec::new(),
        }
    }

    /// Adds the changes of one slice (slices in increasing order, pixels
    /// increasing in each); a change to the same label is dropped.
    pub(crate) fn push_slice(&mut self, slice: usize, changes: &[(u32, u8, u8)]) {
        let changes: Vec<_> = changes.iter().filter(|c| c.1 != c.2).collect();
        if changes.is_empty() {
            return;
        }
        debug_assert!(self.changes.last().is_none_or(|c| c.slice < slice));
        self.changes.push(SliceChanges {
            slice,
            pixels: changes.iter().map(|c| c.0).collect(),
            before: changes.iter().map(|c| c.1).collect(),
            after: changes.iter().map(|c| c.2).collect(),
        });
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// The slices it changes, in order.
    pub fn slices(&self) -> impl Iterator<Item = usize> + '_ {
        self.changes.iter().map(|c| c.slice)
    }

    /// Number of changed voxels.
    pub fn voxels(&self) -> usize {
        self.changes.iter().map(|c| c.pixels.len()).sum()
    }

    /// Whether `map` has the edit's dimensions and every changed voxel
    /// still holds its label from before: the edit can be applied (made on
    /// a copy, nothing written over it since). False, never a panic, for a
    /// malformed edit (slice or pixel out of range, lists of other lengths:
    /// it may come back from a worker); `apply` and `revert` skip what lies
    /// outside the map.
    pub fn applies_to(&self, map: &Labelmap) -> bool {
        (map.cols, map.rows, map.slices) == (self.cols, self.rows, self.slices)
            && self.changes.iter().all(|c| {
                if c.slice >= map.slices
                    || c.pixels.len() != c.before.len()
                    || c.pixels.len() != c.after.len()
                {
                    return false;
                }
                let data = map.slice(c.slice);
                c.pixels
                    .iter()
                    .zip(&c.before)
                    .all(|(&i, &b)| data.get(i as usize) == Some(&b))
            })
    }

    fn write(&self, map: &mut Labelmap, undo: bool) {
        if (map.cols, map.rows, map.slices) != (self.cols, self.rows, self.slices) {
            return;
        }
        let slices = map.slices;
        for c in self.changes.iter().filter(|c| c.slice < slices) {
            let data = map.slice_mut(c.slice);
            let labels = if undo { &c.before } else { &c.after };
            for (&i, &label) in c.pixels.iter().zip(labels) {
                if let Some(v) = data.get_mut(i as usize) {
                    *v = label;
                }
            }
        }
    }

    /// Writes the labels after the edit (nothing on a labelmap of other
    /// dimensions).
    pub fn apply(&self, map: &mut Labelmap) {
        self.write(map, false);
    }

    /// Writes the labels before the edit back.
    pub fn revert(&self, map: &mut Labelmap) {
        self.write(map, true);
    }

    /// The edit as flat arrays, for a worker's reply (typed arrays
    /// transferred, 6 bytes a changed voxel).
    pub fn into_parts(self) -> EditParts {
        let mut parts = EditParts {
            dims: [self.cols, self.rows, self.slices].map(|d| d as u32),
            ..EditParts::default()
        };
        for c in self.changes {
            parts.slices.push(c.slice as u32);
            parts.counts.push(c.pixels.len() as u32);
            parts.pixels.extend(c.pixels);
            parts.before.extend(c.before);
            parts.after.extend(c.after);
        }
        parts
    }

    /// The edit of [`MultiSliceEdit::into_parts`]; `None` when the arrays
    /// do not fit together (counts, lengths, slices out of order).
    pub fn from_parts(parts: EditParts) -> Option<MultiSliceEdit> {
        let total: usize = parts.counts.iter().map(|&n| n as usize).sum();
        if parts.slices.len() != parts.counts.len()
            || parts.slices.windows(2).any(|w| w[0] >= w[1])
            || [parts.pixels.len(), parts.before.len(), parts.after.len()] != [total; 3]
        {
            return None;
        }
        let [cols, rows, slices] = parts.dims.map(|d| d as usize);
        let mut edit = MultiSliceEdit::new(cols, rows, slices);
        let mut at = 0;
        for (&slice, &count) in parts.slices.iter().zip(&parts.counts) {
            let range = at..at + count as usize;
            at = range.end;
            edit.changes.push(SliceChanges {
                slice: slice as usize,
                pixels: parts.pixels[range.clone()].to_vec(),
                before: parts.before[range.clone()].to_vec(),
                after: parts.after[range].to_vec(),
            });
        }
        Some(edit)
    }
}

/// A [`MultiSliceEdit`] as flat arrays: the changed slices in increasing
/// order, the number of changed pixels of each, then every changed pixel
/// (`row × cols + col`), its label before and after, slice after slice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditParts {
    /// Columns, rows and slices of the labelmap.
    pub dims: [u32; 3],
    pub slices: Vec<u32>,
    pub counts: Vec<u32>,
    pub pixels: Vec<u32>,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

#[derive(Debug, Clone)]
enum Edit {
    Slices(Vec<SliceEdit>),
    Voxels(Vec<VoxelChange>),
    Sparse(MultiSliceEdit),
}

impl Edit {
    fn first_slice(&self) -> Option<usize> {
        match self {
            Edit::Slices(e) => e.first().map(|e| e.slice),
            Edit::Voxels(v) => v.first().map(|v| v.slice),
            Edit::Sparse(e) => e.slices().next(),
        }
    }
}

/// Undo/redo stacks of edits. Call `begin` (or `begin_slices`) before an
/// edit and `commit` after it, or `record_voxels` with the changes made.
#[derive(Debug, Clone, Default)]
pub struct History {
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    pending: Vec<(usize, Vec<u8>)>,
}

impl History {
    pub fn begin(&mut self, slice: usize, map: &Labelmap) {
        self.begin_slices(&[slice], map);
    }

    /// Starts an edit that may change any of `slices`.
    pub fn begin_slices(&mut self, slices: &[usize], map: &Labelmap) {
        self.pending = slices.iter().map(|&k| (k, map.slice(k).to_vec())).collect();
    }

    /// Records the edit started by `begin`, unless it changed nothing.
    pub fn commit(&mut self, map: &Labelmap) {
        let edit: Vec<SliceEdit> = std::mem::take(&mut self.pending)
            .into_iter()
            .filter_map(|(slice, before)| {
                let after = map.slice(slice).to_vec();
                (after != before).then_some(SliceEdit {
                    slice,
                    before,
                    after,
                })
            })
            .collect();
        if edit.is_empty() {
            return;
        }
        self.push(Edit::Slices(edit));
    }

    fn push(&mut self, edit: Edit) {
        self.undo.push(edit);
        if self.undo.len() > MAX_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Records voxel changes already applied, as one edit. Changes of the
    /// same voxel are merged (first `before`, last `after`); no-ops dropped.
    pub fn record_voxels(&mut self, changes: &[VoxelChange]) {
        let mut merged: Vec<VoxelChange> = Vec::new();
        let mut index = std::collections::HashMap::new();
        for c in changes {
            match index.get(&(c.col, c.row, c.slice)) {
                Some(&i) => {
                    let m: &mut VoxelChange = &mut merged[i];
                    m.after = c.after;
                }
                None => {
                    index.insert((c.col, c.row, c.slice), merged.len());
                    merged.push(*c);
                }
            }
        }
        merged.retain(|c| c.before != c.after);
        if !merged.is_empty() {
            self.push(Edit::Voxels(merged));
        }
    }

    /// Records an edit already applied (see [`MultiSliceEdit`]), as one
    /// entry; an empty one is not recorded.
    pub fn record(&mut self, edit: MultiSliceEdit) {
        if !edit.is_empty() {
            self.push(Edit::Sparse(edit));
        }
    }

    fn apply(edit: &Edit, map: &mut Labelmap, undo: bool) {
        match edit {
            Edit::Sparse(edit) => edit.write(map, undo),
            Edit::Slices(slices) => {
                for e in slices {
                    map.replace_slice(e.slice, if undo { &e.before } else { &e.after });
                }
            }
            Edit::Voxels(voxels) if undo => {
                for v in voxels.iter().rev() {
                    map.set(v.col, v.row, v.slice, v.before);
                }
            }
            Edit::Voxels(voxels) => {
                for v in voxels {
                    map.set(v.col, v.row, v.slice, v.after);
                }
            }
        }
    }

    /// Restores the slices before the last edit; returns the first one.
    pub fn undo(&mut self, map: &mut Labelmap) -> Option<usize> {
        let edit = self.undo.pop()?;
        History::apply(&edit, map, true);
        let slice = edit.first_slice();
        self.redo.push(edit);
        slice
    }

    pub fn redo(&mut self, map: &mut Labelmap) -> Option<usize> {
        let edit = self.redo.pop()?;
        History::apply(&edit, map, false);
        let slice = edit.first_slice();
        self.undo.push(edit);
        slice
    }

    /// Whether an edit was begun (`begin`, `begin_slices`) and not yet
    /// committed: something recorded meanwhile would mix with it.
    pub fn in_progress(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seg::model::Labelmap;

    #[test]
    fn undo_redo_restore_slices() {
        let mut m = Labelmap::new(2, 1, 2);
        let mut h = History::default();
        h.begin(1, &m);
        m.set(0, 0, 1, 3);
        h.commit(&m);
        assert_eq!(h.undo(&mut m), Some(1));
        assert_eq!(m.slice(1), &[0, 0]);
        assert_eq!(h.undo(&mut m), None);
        assert_eq!(h.redo(&mut m), Some(1));
        assert_eq!(m.slice(1), &[3, 0]);
        assert!(h.can_undo() && !h.can_redo());
    }

    #[test]
    fn history_skips_noop_strokes() {
        let mut m = Labelmap::new(2, 1, 1);
        let mut h = History::default();
        assert!(!h.in_progress());
        h.begin(0, &m);
        assert!(h.in_progress());
        h.commit(&m);
        assert!(!h.in_progress());
        assert!(!h.can_undo());
        assert_eq!(h.undo(&mut m), None);
    }

    #[test]
    fn new_edit_clears_redo_and_depth_is_bounded() {
        let mut m = Labelmap::new(1, 1, 1);
        let mut h = History::default();
        for v in 1..=60u8 {
            h.begin(0, &m);
            m.set(0, 0, 0, v);
            h.commit(&m);
        }
        let mut undone = 0;
        while h.undo(&mut m).is_some() {
            undone += 1;
        }
        assert_eq!(undone, MAX_DEPTH);
        h.begin(0, &m);
        m.set(0, 0, 0, 99);
        h.commit(&m);
        assert!(!h.can_redo());
    }

    #[test]
    fn multi_slice_edit_is_undone_at_once() {
        let mut m = Labelmap::new(1, 1, 4);
        let mut h = History::default();
        h.begin_slices(&[1, 2, 3], &m);
        m.set(0, 0, 1, 5);
        m.set(0, 0, 3, 5);
        h.commit(&m);
        assert_eq!(h.undo(&mut m), Some(1));
        assert_eq!(m.labelled(), 0);
        assert_eq!(h.redo(&mut m), Some(1));
        assert_eq!((m.get(0, 0, 1), m.get(0, 0, 2), m.get(0, 0, 3)), (5, 0, 5));
    }

    #[test]
    fn a_malformed_edit_never_applies_nor_panics() {
        let mut m = Labelmap::new(2, 1, 2);
        m.set(0, 0, 1, 1);
        let original = m.clone();
        // As a worker could send it back: a slice or a pixel out of range.
        for json in [
            r#"{"cols":2,"rows":1,"slices":2,"changes":[{"slice":5,"pixels":[0],"before":[0],"after":[1]}]}"#,
            r#"{"cols":2,"rows":1,"slices":2,"changes":[{"slice":1,"pixels":[7],"before":[0],"after":[1]}]}"#,
            r#"{"cols":2,"rows":1,"slices":2,"changes":[{"slice":1,"pixels":[0,1],"before":[1],"after":[0,1]}]}"#,
        ] {
            let edit: MultiSliceEdit = serde_json::from_str(json).unwrap();
            assert!(!edit.applies_to(&m), "{json}");
            edit.apply(&mut m);
            edit.revert(&mut m);
        }
        let mut good = MultiSliceEdit::new(2, 1, 2);
        good.push_slice(1, &[(0, 1, 0), (1, 0, 1)]);
        assert!(good.applies_to(&original));
        assert!(!MultiSliceEdit::new(2, 1, 3).applies_to(&original));
    }

    #[test]
    fn an_edit_crosses_as_flat_arrays() {
        let mut edit = MultiSliceEdit::new(3, 2, 4);
        edit.push_slice(1, &[(0, 0, 2), (4, 1, 2)]);
        edit.push_slice(3, &[(5, 2, 0)]);
        let parts = edit.clone().into_parts();
        assert_eq!(parts.dims, [3, 2, 4]);
        assert_eq!(parts.slices, [1, 3]);
        assert_eq!(parts.counts, [2, 1]);
        assert_eq!(parts.pixels, [0, 4, 5]);
        assert_eq!(parts.before, [0, 1, 2]);
        assert_eq!(parts.after, [2, 2, 0]);
        assert_eq!(MultiSliceEdit::from_parts(parts.clone()), Some(edit));
        assert_eq!(
            MultiSliceEdit::from_parts(EditParts::default()),
            Some(MultiSliceEdit::new(0, 0, 0))
        );
        // Arrays that do not fit together.
        let broken = [
            EditParts {
                counts: vec![2],
                ..parts.clone()
            },
            EditParts {
                counts: vec![2, 2],
                ..parts.clone()
            },
            EditParts {
                before: vec![0, 1],
                ..parts.clone()
            },
            EditParts {
                after: vec![2, 2, 0, 0],
                ..parts.clone()
            },
            EditParts {
                slices: vec![3, 1],
                ..parts.clone()
            },
            EditParts {
                slices: vec![1, 1],
                ..parts.clone()
            },
        ];
        for b in broken {
            assert_eq!(MultiSliceEdit::from_parts(b.clone()), None, "{b:?}");
        }
    }

    #[test]
    fn voxel_edits_are_merged_and_undone() {
        let mut m = Labelmap::new(2, 2, 3);
        let mut h = History::default();
        let change = |col, slice, before, after| VoxelChange {
            col,
            row: 0,
            slice,
            before,
            after,
        };
        m.set(0, 0, 0, 1);
        m.set(0, 0, 0, 2);
        m.set(1, 0, 2, 1);
        h.record_voxels(&[
            change(0, 0, 0, 1),
            change(0, 0, 1, 2),
            change(1, 2, 0, 1),
            change(1, 1, 0, 0),
        ]);
        assert!(h.can_undo());
        assert_eq!(h.undo(&mut m), Some(0));
        assert_eq!(m.labelled(), 0);
        assert_eq!(h.redo(&mut m), Some(0));
        assert_eq!((m.get(0, 0, 0), m.get(1, 0, 2)), (2, 1));
        h.record_voxels(&[change(0, 1, 0, 0)]);
        assert_eq!(
            h.undo(&mut m),
            Some(0),
            "a no-op voxel edit is not recorded"
        );
    }
}
