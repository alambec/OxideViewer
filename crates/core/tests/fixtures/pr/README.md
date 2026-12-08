# Presentation state fixture

`highdicom_gsps.dcm` is a Grayscale Softcopy Presentation State (SOP class `1.2.840.10008.5.1.4.1.1.11.1`)
written by **highdicom 0.28.2** (`highdicom.pr.GrayscaleSoftcopyPresentationState`, pydicom 3, Python 3.13),
not by OxideViewer: it checks that the core decoder reads what an independent writer produces.

Made on 2026-11-03 with

```
uv run -q --with highdicom python -I scripts/highdicom/make_pr_fixture.py crates/core/tests/fixtures/pr/highdicom_gsps.dcm
```

The script runs `oxideviewer-seed --out` for a phantom (nothing is stored) and refers to its slice 33
(`slice-033.dcm`, image `2.25.120734373844362837390295340990466735314` of series
`2.25.118341739867951599930977896960078828598`; the UIDs change at each run of the script, those are the
ones of the committed file). The image itself is not part of the fixture.

Content (what `crates/core/tests/pr_fixture.rs` asserts):

- label `HIGHDICOM`, description « GSPS written by highdicom », creator `Martin^Jean`, instance 1 of series number 6;
- one referenced image (the slice above), no frame numbers;
- one graphic layer `NODULE`, order 1, description « Nodule », recommended colour yellow (`CIELabColor.from_rgb(255, 255, 0)`);
- one graphic annotation on that layer for the referenced image, holding one `POLYLINE` in `PIXEL` units
  (98, 128)–(158, 128) (column, row) and one text « Nodule » with bounding box (100, 80)–(156, 95), anchor point
  (128, 98) visible, `CENTER` justification;
- one Softcopy VOI LUT: window centre 40, width 400, applying to every referenced image;
- Presentation LUT Shape `INVERSE`;
- the displayed area highdicom always writes: (1, 1)–(256, 256) (column, row), `SCALE TO FIT`, pixel aspect ratio 1\1,
  applying to every image;
- no shutter, no rotation or flip, no overlay.

The Presentation Creation Time written by highdicom carries fractional seconds (`TM` with `.ffffff`) and varies
with the run; the test does not assert it.

highdicom 0.28.2 cannot write a shutter, a spatial transformation, an overlay or a
palette in a presentation state, so the fixture has none of them (the seed's states cover those, checked by
`scripts/check-highdicom.sh --pr` with pydicom, as highdicom 0.28 has no reader for presentation states either).
