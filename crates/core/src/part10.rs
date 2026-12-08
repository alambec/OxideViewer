//! File meta information of the DICOM Part 10 files OxideViewer writes.
//!
//! Every file it writes (SEG, SR, KOS, ANN, and the seed's and tests'
//! objects) names OxideViewer as its implementation (PS3.10 7.1), never the
//! defaults of dicom-rs: build its meta with [`file_meta`].

use dicom_object::FileMetaTableBuilder;

/// OxideViewer's Implementation Class UID (PS3.7 D.3.3.2), under Alambec's
/// private enterprise number 64398; the UIDs of the objects it writes are
/// under another arc, [`crate::uid::OXIDEVIEWER_UID_ROOT`].
pub const IMPLEMENTATION_CLASS_UID: &str = "1.3.6.1.4.1.64398.1.1.1.1";

/// OxideViewer's Implementation Version Name: `OxideViewer` and the
/// workspace's version, e.g. `OxideViewer1.0.0`.
pub const IMPLEMENTATION_VERSION_NAME: &str = concat!("OxideViewer", env!("CARGO_PKG_VERSION"));

/// Longest Implementation Version Name (VR SH).
pub const MAX_IMPLEMENTATION_VERSION_NAME_LEN: usize = 16;

const _: () = assert!(
    IMPLEMENTATION_VERSION_NAME.len() <= MAX_IMPLEMENTATION_VERSION_NAME_LEN,
    "the Implementation Version Name (SH) holds 16 characters at most: shorten it for this version"
);

/// The file meta of a file in `transfer_syntax` written by OxideViewer: its
/// Implementation Class UID and Version Name; the SOP class and instance
/// come from the data set.
pub fn file_meta(transfer_syntax: &str) -> FileMetaTableBuilder {
    FileMetaTableBuilder::new()
        .transfer_syntax(transfer_syntax)
        .implementation_class_uid(IMPLEMENTATION_CLASS_UID)
        .implementation_version_name(IMPLEMENTATION_VERSION_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uid::is_valid_uid;
    use dicom_dictionary_std::{tags, uids};
    use dicom_object::{InMemDicomObject, from_reader};

    #[test]
    fn the_implementation_is_oxideviewer_s() {
        assert!(is_valid_uid(IMPLEMENTATION_CLASS_UID));
        assert_eq!(
            IMPLEMENTATION_VERSION_NAME,
            format!("OxideViewer{}", env!("CARGO_PKG_VERSION"))
        );
        assert!(IMPLEMENTATION_VERSION_NAME.len() <= MAX_IMPLEMENTATION_VERSION_NAME_LEN);
        assert!(
            IMPLEMENTATION_VERSION_NAME
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'\\')
        );
    }

    #[test]
    fn written_files_name_oxideviewer_as_their_implementation() {
        let file = InMemDicomObject::from_element_iter([
            dicom_core::DataElement::new(
                tags::SOP_CLASS_UID,
                dicom_core::VR::UI,
                uids::CT_IMAGE_STORAGE,
            ),
            dicom_core::DataElement::new(tags::SOP_INSTANCE_UID, dicom_core::VR::UI, "1.2.3"),
        ])
        .with_meta(file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
        .unwrap();
        let mut bytes = Vec::new();
        file.write_all(&mut bytes).unwrap();
        let back = from_reader(&bytes[128..]).unwrap();
        let meta = back.meta();
        assert_eq!(meta.implementation_class_uid(), IMPLEMENTATION_CLASS_UID);
        assert_eq!(
            meta.implementation_version_name(),
            Some(IMPLEMENTATION_VERSION_NAME)
        );
        assert_eq!(meta.transfer_syntax(), uids::EXPLICIT_VR_LITTLE_ENDIAN);
    }
}
