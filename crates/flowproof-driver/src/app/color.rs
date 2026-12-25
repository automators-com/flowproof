//! Style checks, and the CSS colours they compare.

/// The CLOSED allowlist of CSS properties a `style` assertion may name.
/// Anything else is a parse error - `style` is not a generic css escape
/// hatch (that is `css:` on the selector). Geometry belongs in
/// `assert_screenshot`, visibility in `is visible`.
pub const STYLE_PROPS: [&str; 3] = ["color", "background-color", "text-transform"];

/// A `style <prop>` value assertion. `color`/`background-color` compare
/// CANONICALLY (parse both sides to RGBA); `text-transform` compares its
/// keyword ASCII case-insensitively. Shared by record and replay so the two
/// executions cannot disagree - the same reason `url_matches` and
/// `numeric_value` live here.
///
/// `Err` is a hard, no-wait failure that names what was seen: an unparseable
/// COMPUTED color cannot become a color by waiting (it fails regardless of
/// negation), and a non-color EXPECTED value is a spec mistake.
pub fn style_matches(
    prop: &str,
    expected: &str,
    negate: bool,
    actual: &str,
) -> Result<bool, String> {
    if prop.eq_ignore_ascii_case("color") || prop.eq_ignore_ascii_case("background-color") {
        let seen = parse_css_color(actual).ok_or_else(|| {
            format!("the computed {prop} is '{actual}', which is not a color value")
        })?;
        let want = parse_css_color(expected)
            .ok_or_else(|| format!("'{expected}' is not a color value"))?;
        let eq = seen == want;
        return Ok(if negate { !eq } else { eq });
    }
    // text-transform (and any future keyword prop): a plain keyword compare.
    let eq = actual.trim().eq_ignore_ascii_case(expected.trim());
    Ok(if negate { !eq } else { eq })
}

/// Parse a CSS color to `[r, g, b, a]` (each 0..=255). Understands named CSS
/// colors, `#rgb`/`#rrggbb` hex, and `rgb()`/`rgba()` (comma- or
/// space-separated, alpha as a 0..1 float or a percentage). Two colors are
/// equal iff their RGBA quadruples are equal, so `red`, `#f00`, `#ff0000` and
/// `rgb(255, 0, 0)` all match the computed `rgb(255, 0, 0)`.
pub fn parse_css_color(input: &str) -> Option<[u8; 4]> {
    let s = input.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = func_body(&lower, "rgba").or_else(|| func_body(&lower, "rgb")) {
        return parse_rgb_components(inner);
    }
    named_css_color(&lower)
}

/// The `…` inside `name(…)`, trimmed - or `None` if `s` is not that call.
pub(super) fn func_body<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    s.strip_prefix(name)?
        .trim_start()
        .strip_prefix('(')?
        .strip_suffix(')')
        .map(str::trim)
}

pub(super) fn parse_hex_color(hex: &str) -> Option<[u8; 4]> {
    let bytes = hex.as_bytes();
    let hx = |c: u8| (c as char).to_digit(16);
    match bytes.len() {
        // #rgb -> each nibble doubled.
        3 => {
            let r = hx(bytes[0])? as u8;
            let g = hx(bytes[1])? as u8;
            let b = hx(bytes[2])? as u8;
            Some([r * 17, g * 17, b * 17, 255])
        }
        // #rrggbb.
        6 => {
            let pair = |i: usize| Some((hx(bytes[i])? * 16 + hx(bytes[i + 1])?) as u8);
            Some([pair(0)?, pair(2)?, pair(4)?, 255])
        }
        _ => None,
    }
}

pub(super) fn parse_rgb_components(inner: &str) -> Option<[u8; 4]> {
    // Accept both the legacy `r, g, b[, a]` and the CSS4 space form
    // `r g b / a`: split on commas, whitespace, and the alpha slash.
    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let channel = |t: &str| -> Option<u8> {
        if let Some(pct) = t.strip_suffix('%') {
            let v: f64 = pct.trim().parse().ok()?;
            Some((v / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8)
        } else {
            let v: f64 = t.parse().ok()?;
            Some(v.round().clamp(0.0, 255.0) as u8)
        }
    };
    let r = channel(parts[0])?;
    let g = channel(parts[1])?;
    let b = channel(parts[2])?;
    let a = match parts.get(3) {
        None => 255u8,
        Some(t) => {
            if let Some(pct) = t.strip_suffix('%') {
                let v: f64 = pct.trim().parse().ok()?;
                (v / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8
            } else {
                let v: f64 = t.parse().ok()?;
                (v * 255.0).round().clamp(0.0, 255.0) as u8
            }
        }
    };
    Some([r, g, b, a])
}

/// The CSS named colors (extended keyword set), each as `[r, g, b]`. Only the
/// EXPECTED side of a comparison is ever a name - `getComputedStyle` returns
/// `rgb()`/`rgba()` - but a spec writes `green`, so the mapping must be here.
pub(super) fn named_css_color(name: &str) -> Option<[u8; 4]> {
    let rgb: [u8; 3] = match name {
        "transparent" => return Some([0, 0, 0, 0]),
        "black" => [0, 0, 0],
        "silver" => [192, 192, 192],
        "gray" | "grey" => [128, 128, 128],
        "white" => [255, 255, 255],
        "maroon" => [128, 0, 0],
        "red" => [255, 0, 0],
        "purple" => [128, 0, 128],
        "fuchsia" | "magenta" => [255, 0, 255],
        "green" => [0, 128, 0],
        "lime" => [0, 255, 0],
        "olive" => [128, 128, 0],
        "yellow" => [255, 255, 0],
        "navy" => [0, 0, 128],
        "blue" => [0, 0, 255],
        "teal" => [0, 128, 128],
        "aqua" | "cyan" => [0, 255, 255],
        "orange" => [255, 165, 0],
        "aliceblue" => [240, 248, 255],
        "antiquewhite" => [250, 235, 215],
        "aquamarine" => [127, 255, 212],
        "azure" => [240, 255, 255],
        "beige" => [245, 245, 220],
        "bisque" => [255, 228, 196],
        "blanchedalmond" => [255, 235, 205],
        "blueviolet" => [138, 43, 226],
        "brown" => [165, 42, 42],
        "burlywood" => [222, 184, 135],
        "cadetblue" => [95, 158, 160],
        "chartreuse" => [127, 255, 0],
        "chocolate" => [210, 105, 30],
        "coral" => [255, 127, 80],
        "cornflowerblue" => [100, 149, 237],
        "cornsilk" => [255, 248, 220],
        "crimson" => [220, 20, 60],
        "darkblue" => [0, 0, 139],
        "darkcyan" => [0, 139, 139],
        "darkgoldenrod" => [184, 134, 11],
        "darkgray" | "darkgrey" => [169, 169, 169],
        "darkgreen" => [0, 100, 0],
        "darkkhaki" => [189, 183, 107],
        "darkmagenta" => [139, 0, 139],
        "darkolivegreen" => [85, 107, 47],
        "darkorange" => [255, 140, 0],
        "darkorchid" => [153, 50, 204],
        "darkred" => [139, 0, 0],
        "darksalmon" => [233, 150, 122],
        "darkseagreen" => [143, 188, 143],
        "darkslateblue" => [72, 61, 139],
        "darkslategray" | "darkslategrey" => [47, 79, 79],
        "darkturquoise" => [0, 206, 209],
        "darkviolet" => [148, 0, 211],
        "deeppink" => [255, 20, 147],
        "deepskyblue" => [0, 191, 255],
        "dimgray" | "dimgrey" => [105, 105, 105],
        "dodgerblue" => [30, 144, 255],
        "firebrick" => [178, 34, 34],
        "floralwhite" => [255, 250, 240],
        "forestgreen" => [34, 139, 34],
        "gainsboro" => [220, 220, 220],
        "ghostwhite" => [248, 248, 255],
        "gold" => [255, 215, 0],
        "goldenrod" => [218, 165, 32],
        "greenyellow" => [173, 255, 47],
        "honeydew" => [240, 255, 240],
        "hotpink" => [255, 105, 180],
        "indianred" => [205, 92, 92],
        "indigo" => [75, 0, 130],
        "ivory" => [255, 255, 240],
        "khaki" => [240, 230, 140],
        "lavender" => [230, 230, 250],
        "lavenderblush" => [255, 240, 245],
        "lawngreen" => [124, 252, 0],
        "lemonchiffon" => [255, 250, 205],
        "lightblue" => [173, 216, 230],
        "lightcoral" => [240, 128, 128],
        "lightcyan" => [224, 255, 255],
        "lightgoldenrodyellow" => [250, 250, 210],
        "lightgray" | "lightgrey" => [211, 211, 211],
        "lightgreen" => [144, 238, 144],
        "lightpink" => [255, 182, 193],
        "lightsalmon" => [255, 160, 122],
        "lightseagreen" => [32, 178, 170],
        "lightskyblue" => [135, 206, 250],
        "lightslategray" | "lightslategrey" => [119, 136, 153],
        "lightsteelblue" => [176, 196, 222],
        "lightyellow" => [255, 255, 224],
        "limegreen" => [50, 205, 50],
        "linen" => [250, 240, 230],
        "mediumaquamarine" => [102, 205, 170],
        "mediumblue" => [0, 0, 205],
        "mediumorchid" => [186, 85, 211],
        "mediumpurple" => [147, 112, 219],
        "mediumseagreen" => [60, 179, 113],
        "mediumslateblue" => [123, 104, 238],
        "mediumspringgreen" => [0, 250, 154],
        "mediumturquoise" => [72, 209, 204],
        "mediumvioletred" => [199, 21, 133],
        "midnightblue" => [25, 25, 112],
        "mintcream" => [245, 255, 250],
        "mistyrose" => [255, 228, 225],
        "moccasin" => [255, 228, 181],
        "navajowhite" => [255, 222, 173],
        "oldlace" => [253, 245, 230],
        "olivedrab" => [107, 142, 35],
        "orangered" => [255, 69, 0],
        "orchid" => [218, 112, 214],
        "palegoldenrod" => [238, 232, 170],
        "palegreen" => [152, 251, 152],
        "paleturquoise" => [175, 238, 238],
        "palevioletred" => [219, 112, 147],
        "papayawhip" => [255, 239, 213],
        "peachpuff" => [255, 218, 185],
        "peru" => [205, 133, 63],
        "pink" => [255, 192, 203],
        "plum" => [221, 160, 221],
        "powderblue" => [176, 224, 230],
        "rosybrown" => [188, 143, 143],
        "royalblue" => [65, 105, 225],
        "saddlebrown" => [139, 69, 19],
        "salmon" => [250, 128, 114],
        "sandybrown" => [244, 164, 96],
        "seagreen" => [46, 139, 87],
        "seashell" => [255, 245, 238],
        "sienna" => [160, 82, 45],
        "skyblue" => [135, 206, 235],
        "slateblue" => [106, 90, 205],
        "slategray" | "slategrey" => [112, 128, 144],
        "snow" => [255, 250, 250],
        "springgreen" => [0, 255, 127],
        "steelblue" => [70, 130, 180],
        "tan" => [210, 180, 140],
        "thistle" => [216, 191, 216],
        "tomato" => [255, 99, 71],
        "turquoise" => [64, 224, 208],
        "violet" => [238, 130, 238],
        "wheat" => [245, 222, 179],
        "whitesmoke" => [245, 245, 245],
        "yellowgreen" => [154, 205, 50],
        "rebeccapurple" => [102, 51, 153],
        _ => return None,
    };
    Some([rgb[0], rgb[1], rgb[2], 255])
}

// These tests live in `tests/unit/app/color.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/app/color.rs"]
mod tests;
