//! How segments that may overlap are spread over layers of segments that
//! never do (one label per voxel): the rule of `decode_seg_layers`, shared
//! with the derivation of an editable copy (`seg::derive`, BF-30).

/// The layer a segment goes to, segments being taken in increasing number:
/// the first of the `layers` layers made so far where it `fits` (none of
/// its voxels is already another segment's), else `layers` — a new layer,
/// after the others.
pub fn first_fit(layers: usize, fits: impl FnMut(usize) -> bool) -> usize {
    (0..layers).position(fits).unwrap_or(layers)
}

/// Layer of each of `numbers` (taken in that order, increasing numbers) by
/// [`first_fit`], when `overlap(a, b)` says whether segments `a` and `b`
/// share a voxel: a segment fits in a layer when it overlaps none of the
/// segments already there. Segments that overlap nothing all go to the
/// first layer.
pub fn assign_by_overlap(numbers: &[u8], overlap: impl Fn(u8, u8) -> bool) -> Vec<usize> {
    let mut members: Vec<Vec<u8>> = Vec::new();
    numbers
        .iter()
        .map(|&n| {
            let layer = first_fit(members.len(), |i| {
                members[i].iter().all(|&m| m == n || !overlap(m, n))
            });
            if layer == members.len() {
                members.push(Vec::new());
            }
            members[layer].push(n);
            layer
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_fit_takes_the_first_layer_that_fits_else_a_new_one() {
        assert_eq!(first_fit(0, |_| true), 0);
        assert_eq!(first_fit(3, |i| i >= 1), 1);
        assert_eq!(first_fit(3, |_| false), 3);
    }

    #[test]
    fn overlapping_segments_go_to_later_layers() {
        // 1 and 2 overlap, 3 overlaps 1 only, 4 overlaps 2 and 3, 5 nothing.
        let pairs = [(1, 2), (1, 3), (2, 4), (3, 4)];
        let overlap = |a: u8, b: u8| pairs.contains(&(a.min(b), a.max(b)));
        assert_eq!(
            assign_by_overlap(&[1, 2, 3, 4, 5], overlap),
            [0, 1, 1, 0, 0],
            "4 overlaps 2 and 3 (layer 1), not 1 (layer 0)"
        );
        // Without 1, the others are packed again.
        assert_eq!(assign_by_overlap(&[2, 3, 4, 5], overlap), [0, 0, 1, 0]);
        assert_eq!(assign_by_overlap(&[], overlap), Vec::<usize>::new());
    }
}
