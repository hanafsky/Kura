use super::*;

#[test]
fn the_status_line_gives_sizes_room_only_when_it_has_it() {
    let sum = crate::dir_size::MarkedSum {
        count: 3,
        bytes: 3 << 20,
        uncounted: 1,
    };
    let wide = status_info(Some("main"), 3, Some(&sum), Some("4.2K"), "5/20", 80);
    assert_eq!(
        wide,
        "git:main  3 selected 3.0M (1 folder(s) not counted)  5/20"
    );
    let mid = status_info(Some("main"), 3, Some(&sum), Some("4.2K"), "5/20", 32);
    assert_eq!(mid, "git:main  3 selected 3.0M+  5/20");
    let narrow = status_info(Some("main"), 3, Some(&sum), Some("4.2K"), "5/20", 10);
    assert_eq!(narrow, "git:main  3 selected  5/20");
    // Without marks: the size under the cursor.
    assert_eq!(
        status_info(None, 0, None, Some("4.2K"), "5/20", 40),
        "4.2K  5/20"
    );
    assert_eq!(status_info(None, 0, None, Some("4.2K"), "5/20", 5), "5/20");
    assert_eq!(status_info(None, 0, None, None, "5/20", 40), "5/20");
}
