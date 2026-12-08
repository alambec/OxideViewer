# Key Object Selection fixtures

Two Key Object Selection Documents (SOP class `1.2.840.10008.5.1.4.1.1.88.59`, modality `KO`) written by
**highdicom 0.29.0** (`highdicom.ko.KeyObjectSelectionDocument`, pydicom 3.0.2, Python 3.12), not by OxideViewer:
a second producer, to check that the core decoder (`core::kos::decode_kos`) reads what another writer produces.
`reads_the_highdicom_fixtures` (`crates/core/src/kos.rs`) asserts what follows; `scripts/check-highdicom.sh --ko`
also reads them with highdicom and `check_ko.py --foreign`, and with `dciodvfy` (no error, no warning).

Made on 2026-11-23 with

```
uv run -q --python 3.12 --with highdicom python -I scripts/highdicom/make_ko_fixture.py crates/core/tests/fixtures/kos
```

The files are reproducible byte for byte (fixed UIDs, dates and times; highdicom's clock stamps are overwritten).
The referenced images are not part of the fixture: bare data sets with the UIDs below, under the root
`1.2.826.0.1.3680043.10.511.9` (written `R.` here).

What highdicom writes, and the core's own documents do not: a `CONTINUOUS` root, every IMAGE item named
`260753009` SCT « Source » (the core writes `SEPARATE` and unnamed items, like the IDC's KOS), a
`ContributingEquipmentSequence`, no Series Description. What highdicom cannot write, which `make_ko_fixture.py`
adds with pydicom: frame numbers, a presentation state under an image, the evidence of a second study (highdicom
refuses several studies; a KOS has no Pertinent Other Evidence, so the study is a second item of the Current
Requested Procedure Evidence), and the series description.

Common to both: study `R.1` (patient `Doe^Jane`, `PID-KO`, study date 20261030 101500), series `R.7` (« Images clés »,
series number 405), content date 20261030, time 120000, institution « CHU Exemple », manufacturer `highdicom`,
character set `ISO_IR 192`.

## `kos-rejected.dcm`

- SOP instance `R.20`, instance number 1.
- Title `113001` DCM « Rejected for Quality Reasons » (IHE IOCM): `is_rejection()`, its images are listed.
- No observer, no description.
- Two images, no frame, no presentation state: CT `R.10.1` and `R.10.2` of series `R.2`.
- Evidence: those two instances.

## `kos-of-interest.dcm`

- SOP instance `R.21`, instance number 2.
- Title `113000` DCM « Of Interest ».
- Observer (person) `Martin^Jean`; description (TEXT 113012) « Sphères du fantôme ».
- Four images, in this order:
  1. CT `R.10.3` (series `R.2`);
  2. frame **3** of the Enhanced CT `R.11` (class `1.2.840.10008.5.1.4.1.1.2.1`, series `R.3`);
  3. CT `R.10.1` (series `R.2`) shown with the Grayscale Softcopy Presentation State `R.12` (series `R.4`), nested in
     the image's Referenced SOP Sequence (PS3.3 C.18.3.1.1, IHE KIN);
  4. MR `R.13` (class `1.2.840.10008.5.1.4.1.1.4`, series `R.6`) of **another study**, `R.5`.
- Evidence: `R.10.1`, `R.10.3`, `R.11`, `R.12`, `R.13`; the last one in a study item `R.5`, the others in `R.1`.
