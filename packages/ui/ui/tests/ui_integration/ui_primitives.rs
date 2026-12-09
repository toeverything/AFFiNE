use ui::{Bounds, ScaledPixels, SharedString, TransformationMatrix, point, size};

#[test]
fn transformation_matrix_map_bounds_scales_and_translates() {
    let matrix = TransformationMatrix::unit()
        .translate(point(ScaledPixels(10.0), ScaledPixels(20.0)))
        .scale(size(2.0, 2.0));
    let local = Bounds::new(
        point(ScaledPixels(5.0), ScaledPixels(10.0)),
        size(ScaledPixels(100.0), ScaledPixels(50.0)),
    );
    let mapped = matrix.map_bounds(local);
    assert_eq!(mapped.origin.x, ScaledPixels(20.0));
    assert_eq!(mapped.origin.y, ScaledPixels(40.0));
    assert_eq!(mapped.size.width, ScaledPixels(200.0));
    assert_eq!(mapped.size.height, ScaledPixels(100.0));

    let scaled = matrix.scale_translation(2.0);
    assert_eq!(scaled.translation, [20.0, 40.0]);
}

#[test]
fn format_arguments_borrow_literals_and_render_values() {
    let args = format_args!("a long static string for the literal path");
    let literal = args.as_str().unwrap();
    assert_eq!(SharedString::from(args).as_ptr(), literal.as_ptr());
    let value = std::hint::black_box(42);
    assert_eq!(
        SharedString::from(format_args!("value {value}")),
        "value 42"
    );
}
