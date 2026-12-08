//! `uid::set_reproducible` changes a process-wide state: its one test lives alone in this file (a process of its own).

use oxideviewer_core::uid::{generate_uid, is_valid_uid, set_reproducible};

#[test]
fn same_calls_give_the_same_uids_and_none_goes_back_to_random() {
    let run = |seed| {
        set_reproducible(Some(seed));
        (0..3).map(|_| generate_uid()).collect::<Vec<_>>()
    };
    let (a, b, other) = (run(1), run(1), run(2));
    assert_eq!(a, b);
    assert_ne!(a, other);
    assert!(a.iter().all(|u| is_valid_uid(u)));
    assert!(a[0] != a[1] && a[1] != a[2], "the rank makes each UID new");
    set_reproducible(None);
    assert_ne!(generate_uid(), generate_uid());
    assert_ne!(generate_uid(), a[0]);
}
