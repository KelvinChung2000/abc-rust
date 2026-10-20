mod common;

use abc_rust::io::BoxLibrary;
use common::fixture_dir;

#[test]
fn parses_yosys_box_file() {
    let text = std::fs::read_to_string(fixture_dir("ctrl", 6).join("input.box")).unwrap();
    let lib = BoxLibrary::parse(&text).unwrap();
    assert_eq!(lib.boxes.len(), 3);
    assert_eq!(
        (
            lib.boxes[0].name.as_str(),
            lib.boxes[0].id,
            lib.boxes[0].whitebox,
            lib.boxes[0].input_count,
            lib.boxes[0].output_count
        ),
        ("$__DFF_P__$abc9_flop", 1, true, 3, 1)
    );
    assert_eq!(lib.boxes[2].delays, vec![Some(0)]);
}
