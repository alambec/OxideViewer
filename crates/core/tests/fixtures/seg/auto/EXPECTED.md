# SEG written by highdicom, as an AI segmentation tool writes them (BF-30)

Written by `scripts/highdicom/make_auto_seg_fixture.py` (highdicom's `Segmentation`, fixed UIDs and
dates, byte for byte reproducible). The decoder of the core must read all of it
(`seg::decode` tests `foreign_auto_seg_keeps_modifiers_region_algorithm_and_tracking`).

Source images: three CT slices, 4 x 4 pixels of 1 mm, 2 mm apart, origin (-2, -2, 2k), orientation
(1, 0, 0, 0, 1, 0), SOP Instance UIDs `1.2.3.4.<k>` (k = 0..2), series `1.2.3.4`, study `1.2.3`,
frame of reference `1.9`: the stack of the core's encoder tests.

Both files: `Segmentation Type` as named, `Content Description` « Automatic segmentation of liver,
left lung and right kidney », series description « Segmentation automatique », three segments, all
`AUTOMATIC`, `Segment Algorithm Name` « Synthetic segmenter » (algorithm identification: version
1.0, family DCM 123110 « Artificial Intelligence »), category SCT 91723000 « Anatomical Structure »:

| N | Label | Type | Modifier | Anatomic region | Tracking ID | Tracking UID |
|---|---|---|---|---|---|---|
| 1 | Foie | SCT 10200004 Liver | none | SCT 818981001 Abdomen | `liver-1` | `1.2.826.0.1.3680043.10.511.30.1` |
| 2 | Poumon, gauche | SCT 39607008 Lung | SCT 7771000 Left | SCT 816094009 Thorax | `lung-1` | `1.2.826.0.1.3680043.10.511.30.2` |
| 3 | Rein, droit | SCT 64033007 Kidney | SCT 24028007 Right | SCT 818981001 Abdomen | `kidney-1` | `1.2.826.0.1.3680043.10.511.30.3` |

Meanings are those of pydicom's code dictionary (`pydicom.sr.codedict.codes.SCT`). highdicom writes
the Anatomic Region Sequence inside the Segment item and the modifiers inside the Segmented
Property Type Code Sequence item.

Voxels (slice k, row, column), disjoint:

- Foie, 6: k0 (0,0) (0,1) (1,0) (1,1); k1 (0,0) (0,1)
- Poumon, gauche, 4: k1 (2,2) (2,3) (3,2); k2 (2,2)
- Rein, droit, 2: k2 (0,3) (1,3)

`auto-binary.dcm`: BINARY, 1 bit per pixel, 5 frames (one per segment and non-empty slice: Foie k0, k1; Poumon k1, k2; Rein k2).
`auto-fractional.dcm`: FRACTIONAL PROBABILITY, 8 bits, the same 5 frames, Maximum Fractional Value 255: the first voxel of
each segment in the list above is 1.0 (255), the others 0.8 (204). The core keeps every non-zero
fraction.
