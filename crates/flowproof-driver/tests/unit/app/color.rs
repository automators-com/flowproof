//! Unit tests for `src/app/color.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::{parse_css_color, style_matches};

#[test]
fn colors_compare_canonically() {
    // Every spelling of pure red parses to the same RGBA as the computed
    // `rgb(255, 0, 0)`, so a spec may write any of them.
    let red = parse_css_color("rgb(255, 0, 0)").expect("computed red");
    for spelling in [
        "red",
        "#f00",
        "#ff0000",
        "#FF0000",
        "rgb(255,0,0)",
        "rgba(255, 0, 0, 1)",
    ] {
        assert_eq!(parse_css_color(spelling), Some(red), "'{spelling}' == red");
    }
    // Different colors are not equal.
    assert_ne!(parse_css_color("green"), parse_css_color("lime"));
    assert_eq!(parse_css_color("green"), Some([0, 128, 0, 255]));
    // Alpha participates: translucent red is not opaque red.
    assert_ne!(parse_css_color("rgba(255,0,0,0.5)"), Some(red));
    // Non-colors do not parse.
    assert_eq!(parse_css_color("not-a-color"), None);
    assert_eq!(parse_css_color("100px"), None);
}

#[test]
fn style_matches_colors_and_keywords() {
    // Canonical color equality, both polarities.
    assert_eq!(
        style_matches("color", "red", false, "rgb(255, 0, 0)"),
        Ok(true)
    );
    assert_eq!(
        style_matches("color", "green", true, "rgb(255, 0, 0)"),
        Ok(true)
    );
    assert_eq!(
        style_matches("color", "green", false, "rgb(255, 0, 0)"),
        Ok(false)
    );
    // text-transform is a case-insensitive keyword compare.
    assert_eq!(
        style_matches("text-transform", "UPPERCASE", false, "uppercase"),
        Ok(true)
    );
    // An unparseable computed color fails naming what was seen, whatever
    // the polarity.
    assert!(style_matches("color", "red", false, "chartreuseish").is_err());
    assert!(style_matches("color", "red", true, "chartreuseish").is_err());
}

// Every CSS colour name a `style` check may be written with, and the
// `rgb()` forms a browser may report.

/// Each name with the value the CSS named-colour list gives it. The value
/// is written as hex, so a wrong entry in the table fails here instead of
/// agreeing with itself.
const NAMED: &[(&str, &str)] = &[
    ("black", "#000000"),
    ("silver", "#c0c0c0"),
    ("gray", "#808080"),
    ("grey", "#808080"),
    ("white", "#ffffff"),
    ("maroon", "#800000"),
    ("red", "#ff0000"),
    ("purple", "#800080"),
    ("fuchsia", "#ff00ff"),
    ("magenta", "#ff00ff"),
    ("green", "#008000"),
    ("lime", "#00ff00"),
    ("olive", "#808000"),
    ("yellow", "#ffff00"),
    ("navy", "#000080"),
    ("blue", "#0000ff"),
    ("teal", "#008080"),
    ("aqua", "#00ffff"),
    ("cyan", "#00ffff"),
    ("orange", "#ffa500"),
    ("aliceblue", "#f0f8ff"),
    ("antiquewhite", "#faebd7"),
    ("aquamarine", "#7fffd4"),
    ("azure", "#f0ffff"),
    ("beige", "#f5f5dc"),
    ("bisque", "#ffe4c4"),
    ("blanchedalmond", "#ffebcd"),
    ("blueviolet", "#8a2be2"),
    ("brown", "#a52a2a"),
    ("burlywood", "#deb887"),
    ("cadetblue", "#5f9ea0"),
    ("chartreuse", "#7fff00"),
    ("chocolate", "#d2691e"),
    ("coral", "#ff7f50"),
    ("cornflowerblue", "#6495ed"),
    ("cornsilk", "#fff8dc"),
    ("crimson", "#dc143c"),
    ("darkblue", "#00008b"),
    ("darkcyan", "#008b8b"),
    ("darkgoldenrod", "#b8860b"),
    ("darkgray", "#a9a9a9"),
    ("darkgrey", "#a9a9a9"),
    ("darkgreen", "#006400"),
    ("darkkhaki", "#bdb76b"),
    ("darkmagenta", "#8b008b"),
    ("darkolivegreen", "#556b2f"),
    ("darkorange", "#ff8c00"),
    ("darkorchid", "#9932cc"),
    ("darkred", "#8b0000"),
    ("darksalmon", "#e9967a"),
    ("darkseagreen", "#8fbc8f"),
    ("darkslateblue", "#483d8b"),
    ("darkslategray", "#2f4f4f"),
    ("darkslategrey", "#2f4f4f"),
    ("darkturquoise", "#00ced1"),
    ("darkviolet", "#9400d3"),
    ("deeppink", "#ff1493"),
    ("deepskyblue", "#00bfff"),
    ("dimgray", "#696969"),
    ("dimgrey", "#696969"),
    ("dodgerblue", "#1e90ff"),
    ("firebrick", "#b22222"),
    ("floralwhite", "#fffaf0"),
    ("forestgreen", "#228b22"),
    ("gainsboro", "#dcdcdc"),
    ("ghostwhite", "#f8f8ff"),
    ("gold", "#ffd700"),
    ("goldenrod", "#daa520"),
    ("greenyellow", "#adff2f"),
    ("honeydew", "#f0fff0"),
    ("hotpink", "#ff69b4"),
    ("indianred", "#cd5c5c"),
    ("indigo", "#4b0082"),
    ("ivory", "#fffff0"),
    ("khaki", "#f0e68c"),
    ("lavender", "#e6e6fa"),
    ("lavenderblush", "#fff0f5"),
    ("lawngreen", "#7cfc00"),
    ("lemonchiffon", "#fffacd"),
    ("lightblue", "#add8e6"),
    ("lightcoral", "#f08080"),
    ("lightcyan", "#e0ffff"),
    ("lightgoldenrodyellow", "#fafad2"),
    ("lightgray", "#d3d3d3"),
    ("lightgrey", "#d3d3d3"),
    ("lightgreen", "#90ee90"),
    ("lightpink", "#ffb6c1"),
    ("lightsalmon", "#ffa07a"),
    ("lightseagreen", "#20b2aa"),
    ("lightskyblue", "#87cefa"),
    ("lightslategray", "#778899"),
    ("lightslategrey", "#778899"),
    ("lightsteelblue", "#b0c4de"),
    ("lightyellow", "#ffffe0"),
    ("limegreen", "#32cd32"),
    ("linen", "#faf0e6"),
    ("mediumaquamarine", "#66cdaa"),
    ("mediumblue", "#0000cd"),
    ("mediumorchid", "#ba55d3"),
    ("mediumpurple", "#9370db"),
    ("mediumseagreen", "#3cb371"),
    ("mediumslateblue", "#7b68ee"),
    ("mediumspringgreen", "#00fa9a"),
    ("mediumturquoise", "#48d1cc"),
    ("mediumvioletred", "#c71585"),
    ("midnightblue", "#191970"),
    ("mintcream", "#f5fffa"),
    ("mistyrose", "#ffe4e1"),
    ("moccasin", "#ffe4b5"),
    ("navajowhite", "#ffdead"),
    ("oldlace", "#fdf5e6"),
    ("olivedrab", "#6b8e23"),
    ("orangered", "#ff4500"),
    ("orchid", "#da70d6"),
    ("palegoldenrod", "#eee8aa"),
    ("palegreen", "#98fb98"),
    ("paleturquoise", "#afeeee"),
    ("palevioletred", "#db7093"),
    ("papayawhip", "#ffefd5"),
    ("peachpuff", "#ffdab9"),
    ("peru", "#cd853f"),
    ("pink", "#ffc0cb"),
    ("plum", "#dda0dd"),
    ("powderblue", "#b0e0e6"),
    ("rosybrown", "#bc8f8f"),
    ("royalblue", "#4169e1"),
    ("saddlebrown", "#8b4513"),
    ("salmon", "#fa8072"),
    ("sandybrown", "#f4a460"),
    ("seagreen", "#2e8b57"),
    ("seashell", "#fff5ee"),
    ("sienna", "#a0522d"),
    ("skyblue", "#87ceeb"),
    ("slateblue", "#6a5acd"),
    ("slategray", "#708090"),
    ("slategrey", "#708090"),
    ("snow", "#fffafa"),
    ("springgreen", "#00ff7f"),
    ("steelblue", "#4682b4"),
    ("tan", "#d2b48c"),
    ("thistle", "#d8bfd8"),
    ("tomato", "#ff6347"),
    ("turquoise", "#40e0d0"),
    ("violet", "#ee82ee"),
    ("wheat", "#f5deb3"),
    ("whitesmoke", "#f5f5f5"),
    ("yellowgreen", "#9acd32"),
    ("rebeccapurple", "#663399"),
];

#[test]
fn every_named_colour_has_its_css_value() {
    for (name, hex) in NAMED {
        let wanted = parse_css_color(hex);
        assert!(wanted.is_some(), "'{hex}' is a colour");
        assert_eq!(parse_css_color(name), wanted, "'{name}' is {hex}");
    }
}

#[test]
fn a_colour_name_is_read_in_any_letter_case() {
    assert_eq!(parse_css_color("RebeccaPurple"), parse_css_color("#663399"));
}

#[test]
fn transparent_is_black_with_no_opacity() {
    assert_eq!(parse_css_color("transparent"), Some([0, 0, 0, 0]));
}

#[test]
fn percentages_are_read_as_a_share_of_the_full_channel() {
    assert_eq!(
        parse_css_color("rgb(100%, 0%, 50%)"),
        Some([255, 0, 128, 255])
    );
    assert_eq!(
        parse_css_color("rgb(255 0 0 / 50%)"),
        Some([255, 0, 0, 128])
    );
}

#[test]
fn a_malformed_colour_is_not_a_colour() {
    // A hex colour has three or six digits.
    assert_eq!(parse_css_color("#ff00"), None);
    // `rgb()` takes three channels, or four with the opacity.
    assert_eq!(parse_css_color("rgb(255, 0)"), None);
    assert_eq!(parse_css_color("rgb(1, 2, 3, 4, 5)"), None);
}

#[test]
fn an_expected_value_that_is_no_colour_is_named_in_the_failure() {
    let reason = style_matches("color", "reddish", false, "rgb(255, 0, 0)")
        .expect_err("'reddish' is not a colour");
    assert_eq!(reason, "'reddish' is not a color value");
}
