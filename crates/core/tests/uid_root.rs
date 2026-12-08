//! The process-wide UID root (`uid::set_uid_root`), in its own test binary
//! (a process of its own): the unit tests expect the default `2.25` root.

use oxideviewer_core::json::DicomJson;
use oxideviewer_core::kos::{KeyImageRef, KeyObjectTitle, KosOptions, encode_kos};
use oxideviewer_core::seg::Code;
use oxideviewer_core::sr::decode_sr;
use oxideviewer_core::sr::{
    ContentItem, ContentValue, Evidence, Relationship, SrError, SrOptions, encode_sr,
};
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::uid::{
    OXIDEVIEWER_UID_ROOT, UidRootError, check_uid_root, generate_uid, is_valid_uid,
    set_configured_uid_root, set_uid_root, uid_root,
};
use serde_json::json;

fn source() -> InstanceMeta {
    InstanceMeta::from_json(
        &DicomJson::from_value(json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
            "00080018": {"vr": "UI", "Value": ["1.2.3.4.5"]},
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
            "00080060": {"vr": "CS", "Value": ["CT"]}
        }))
        .unwrap(),
    )
    .unwrap()
}

fn report() -> ContentItem {
    ContentItem::new(
        Relationship::Contains,
        Code::new("126000", "DCM", "Imaging Measurement Report"),
        ContentValue::Container,
    )
}

fn key_images() -> Vec<KeyImageRef> {
    vec![KeyImageRef {
        image: Evidence {
            study_uid: "1.2.3".into(),
            series_uid: "1.2.3.4".into(),
            sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".into(),
            sop_instance_uid: "1.2.3.4.5".into(),
        },
        frames: Vec::new(),
        presentation: None,
    }]
}

fn kos() -> Result<oxideviewer_core::sr::EncodedSr, SrError> {
    encode_kos(
        &KeyObjectTitle::OfInterest,
        &key_images(),
        "",
        &source(),
        &KosOptions::default(),
    )
}

// One test: the steps share the process-wide root.
#[test]
fn the_configured_root_prefixes_the_generated_uids_and_an_invalid_one_stops_the_encoders() {
    // Default: 2.25.
    assert!(generate_uid().starts_with("2.25."));
    assert_eq!(uid_root(), None);

    // A valid root: every UID of an encoded SR is under it.
    let root = "1.2.826.0.1.3680043.10.543";
    set_uid_root(Some(root)).unwrap();
    assert_eq!(uid_root().as_deref(), Some(root));
    let uid = generate_uid();
    assert!(
        uid.starts_with(&format!("{root}.")) && uid.len() <= 64,
        "{uid}"
    );
    let encoded = encode_sr(&report(), &source(), &[], &SrOptions::default()).unwrap();
    assert!(encoded.series_uid.starts_with(&format!("{root}.")));
    assert!(encoded.sop_uid.starts_with(&format!("{root}.")));
    let back = decode_sr(&encoded.part10).unwrap();
    assert_eq!(back.root.value, ContentValue::Container);
    let encoded = kos().unwrap();
    assert!(encoded.series_uid.starts_with(&format!("{root}.")));
    assert!(encoded.sop_uid.starts_with(&format!("{root}.")));

    // An invalid root: refused, and nothing is encoded until it is fixed.
    let too_long = format!("1.2.{}", "9".repeat(60));
    let err = set_uid_root(Some(&too_long)).unwrap_err();
    assert!(matches!(err, UidRootError::TooLong { .. }));
    assert_eq!(check_uid_root(), Err(err.clone()));
    assert_eq!(
        encode_sr(&report(), &source(), &[], &SrOptions::default()),
        Err(SrError::Uid(err.clone()))
    );
    assert!(
        encode_sr(&report(), &source(), &[], &SrOptions::default())
            .unwrap_err()
            .to_string()
            .contains("trop long")
    );
    // invalid_uid_root_is_refused (BF-26): nor a Key Object Selection.
    assert_eq!(kos(), Err(SrError::Uid(err.clone())));

    // No root (or a blank one): back to 2.25.
    set_uid_root(Some("  ")).unwrap();
    assert_eq!(check_uid_root(), Ok(()));
    let encoded = encode_sr(&report(), &source(), &[], &SrOptions::default()).unwrap();
    assert!(encoded.sop_uid.starts_with("2.25."));
    set_uid_root(None).unwrap();
    assert!(generate_uid().starts_with("2.25."));

    // A deployment's root: OxideViewer's when none is given (or a blank one).
    for given in [None, Some(""), Some("  ")] {
        set_configured_uid_root(given).unwrap();
        assert_eq!(uid_root().as_deref(), Some(OXIDEVIEWER_UID_ROOT));
        let uid = generate_uid();
        assert!(
            uid.starts_with(&format!("{OXIDEVIEWER_UID_ROOT}.")),
            "{uid}"
        );
        assert!(is_valid_uid(&uid), "{uid}");
    }
    set_configured_uid_root(Some(root)).unwrap();
    assert_eq!(uid_root().as_deref(), Some(root));
    // 2.25 asked for: UUID UIDs, not random digits under 2.25.
    for given in ["2.25", " 2.25. "] {
        set_configured_uid_root(Some(given)).unwrap();
        assert_eq!(uid_root(), None);
        let uid = generate_uid();
        let uuid: u128 = uid.strip_prefix("2.25.").unwrap().parse().unwrap();
        assert_eq!((uuid >> 76) & 0xF, 4, "{uid}");
    }
    assert!(set_configured_uid_root(Some(&too_long)).is_err());
    assert!(check_uid_root().is_err());
}
