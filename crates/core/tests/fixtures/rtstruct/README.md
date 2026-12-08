# RTSTRUCT fixture

`rt_utils_ring.dcm`: an RT Structure Set written by **rt-utils 1.2.7**
(OpenCV 5.0.0.93, pydicom 3.0.2), not by OxideViewer, read by
`crates/core/tests/rtstruct_fixture.rs`.

- Small CT made by pydicom: 32 × 32 pixels of 1 mm (first pixel centre at
  (−16, −16)), 8 slices 2 mm apart from z = 0, frame of reference
  `1.2.826.0.1.3680043.10.1561.1`, series `1.2.826.0.1.3680043.10.1561.3`.
- `Anneau` (red): a 20 × 20 pixel square with an 8 × 8 hole, slices 2 to 5
  (z = 4 to 10). rt-utils traces each plane as two contours, the hole being
  the second one: a reader must combine them by even-odd.
- `Disque` (green): a disc of radius 5 pixels around pixel (column 20, row 12),
  slices 3 to 6.

Regenerate with:

```sh
uv run -q --with rt-utils --with pydicom --with numpy python -I \
  scripts/highdicom/make_rtstruct_fixture.py crates/core/tests/fixtures/rtstruct/rt_utils_ring.dcm
```

rt-utils writes new UIDs for the structure set on each run; the tests only
depend on the fixed CT identifiers above.
