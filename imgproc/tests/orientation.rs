//! The orientation model on a synthetic text page (A4, 100 dpi), in all four
//! rotations.

use scanmanager_imgproc::orient::{Orientation, detect_orientation};

fn page() -> image::DynamicImage {
    image::load_from_memory(include_bytes!("fixtures/text-page.png")).expect("fixture decodes")
}

#[test]
fn detects_each_rotation_and_corrects_it() {
    let upright = page();
    // `rotate90` turns clockwise
    let cases = [
        (upright.clone(), 0),
        (upright.rotate90(), 90),
        (upright.rotate180(), 180),
        (upright.rotate270(), 270),
    ];
    for (img, degrees) in cases {
        let orient = detect_orientation(&img).unwrap();
        assert_eq!(orient.degrees(), degrees, "page rotated by {degrees}°");

        let fixed = orient.correct(img);
        assert!(
            matches!(detect_orientation(&fixed).unwrap(), Orientation::None),
            "page rotated by {degrees}° is upright after correcting"
        );
    }
}
