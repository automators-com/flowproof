//! Unit tests for `src/vision.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test: nothing in
//! `tests/unit/` is a test target of its own.

use super::fake::{FakeOcr, FakeScreen};
use super::*;

fn blank_frame() -> RgbaImage {
    RgbaImage::from_pixel(400, 200, image::Rgba([255, 255, 255, 255]))
}

fn login_lines() -> Vec<OcrLine> {
    vec![
        OcrLine::new("User name", (20, 20, 90, 16)),
        OcrLine::new("Password", (20, 60, 80, 16)),
        OcrLine::new("Sign in", (20, 100, 70, 20)),
        OcrLine::new("Sign in with SSO", (20, 140, 150, 16)),
    ]
}

fn driver() -> VisionAppDriver<FakeScreen, FakeOcr> {
    VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(login_lines()),
    )
}

fn anchor(text: &str) -> UiaSelector {
    UiaSelector {
        name: Some(text.into()),
        ..UiaSelector::default()
    }
}

fn control(name: &str, rect: PixelRect) -> AccessibleControl {
    AccessibleControl {
        name: name.into(),
        control_type: "Button".into(),
        rect,
    }
}

/// Calculator draws `=` as strokes OCR never reads, and names the key
/// `Equals`; an icon-only toolbar button has no text at all. Where the
/// window has an accessibility tree, the name it reports is found when
/// OCR finds nothing.
#[test]
fn a_key_ocr_cannot_read_is_found_by_the_name_the_tree_gives_it() {
    let mut d = driver();
    d.screen.controls = vec![
        control("Equals", (300, 150, 60, 40)),
        control("Settings", (360, 0, 30, 30)),
    ];
    d.invoke(&anchor("=")).expect("found as Equals");
    d.invoke(&anchor("settings"))
        .expect("found by name, any case");
    assert_eq!(d.screen.clicks, vec![(330, 170), (375, 15)]);
    assert_eq!(
        d.screen.scrolls,
        Vec::<i32>::new(),
        "no search: it is on screen"
    );
}

/// A toolbar button drawn only as an icon, over Citrix: the scene names
/// it by its pixels, and a step using that name clicks it - wherever it
/// is on the next run.
#[test]
fn an_icon_offered_in_the_scene_is_clicked_by_its_name() {
    let mut frame = blank_frame();
    for i in 0..16 {
        for t in 0..3 {
            frame.put_pixel(300 + i, 80 + i.min(13) + t, image::Rgba([20, 20, 20, 255]));
            frame.put_pixel(300 + t, 80 + i, image::Rgba([20, 20, 20, 255]));
        }
    }
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![frame]),
        FakeOcr::with_lines(login_lines()),
    );
    let scene = d.scene().expect("scene").expect("some");
    let entries: Vec<serde_json::Value> = serde_json::from_str(&scene).expect("json");
    let icon = entries
        .iter()
        .find(|e| e["kind"] == "icon")
        .and_then(|e| e["target"].as_str())
        .expect("an icon in the scene")
        .trim_start_matches("text:")
        .to_string();
    d.invoke(&anchor(&icon)).expect("clicks the icon");
    let (x, y) = d.screen.clicks[0];
    assert!((300..318).contains(&x) && (80..98).contains(&y), "{x},{y}");
}

#[test]
fn drag_presses_on_one_anchor_and_releases_on_the_other_and_hover_presses_nothing() {
    let mut d = driver();
    d.drag(&anchor("Sign in"), &anchor("Password"))
        .expect("drags");
    d.hover(&anchor("User name")).expect("hovers");
    assert_eq!(d.screen.drags, vec![((55, 110), (60, 68))]);
    assert_eq!(d.screen.hovers, vec![(65, 28)]);
    assert!(d.screen.clicks.is_empty());
    // A drop target that is not there fails before the button goes down.
    assert!(d.drag(&anchor("Sign in"), &anchor("Nowhere")).is_err());
    assert_eq!(d.screen.drags.len(), 1);
}

#[test]
fn two_engines_reading_one_line_count_it_once_and_differing_readings_both_stay() {
    let merged = merge_readings(
        vec![
            OcrLine::new("Total", (10, 10, 50, 16)),
            OcrLine::new("Sta ndard", (10, 40, 80, 16)),
        ],
        vec![
            OcrLine::new("total:", (11, 11, 52, 15)),
            OcrLine::new("Standard", (10, 40, 80, 16)),
            OcrLine::new("7", (200, 200, 10, 16)),
        ],
    );
    let texts: Vec<&str> = merged.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, vec!["Total", "Sta ndard", "Standard", "7"]);
}

/// Windows Settings shows "Windows Update" as the page heading above
/// the nav item of that name; reading order took the heading, and the
/// click did nothing. A control the tree names exactly is the target.
#[test]
fn a_control_named_exactly_beats_the_same_text_elsewhere() {
    let mut d = driver();
    d.screen.controls = vec![control("Sign in", (300, 150, 60, 40))];
    d.invoke(&anchor("Sign in")).expect("clicks");
    assert_eq!(d.screen.clicks, vec![(330, 170)]);
}

/// The tree reports a control under a popup menu as if it showed; a
/// click there reaches the menu. Covered, the text that shows wins.
#[test]
fn a_named_control_something_covers_gives_way_to_the_text_on_screen() {
    let mut d = driver();
    d.screen.controls = vec![control("Sign in", (300, 150, 60, 40))];
    d.screen.covered = vec![(280, 140, 100, 60)];
    d.invoke(&anchor("Sign in")).expect("clicks");
    assert_eq!(d.screen.clicks, vec![(55, 110)]);
}

/// A control is the field itself: typing into an edit box the tree
/// names lands inside it, not a label-height to its right.
#[test]
fn typing_into_a_named_control_lands_inside_it() {
    let mut d = driver();
    d.screen.controls = vec![AccessibleControl {
        name: "Search".into(),
        control_type: "Edit".into(),
        rect: (100, 160, 200, 30),
    }];
    d.type_text(&anchor("Search"), "cats").expect("types");
    assert_eq!(d.screen.clicks, vec![(200, 175)]);
}

/// The tree's controls are offered to the authoring model by name - but
/// a button whose caption OCR already read is listed once, as text.
#[test]
fn the_scene_offers_what_only_the_tree_names() {
    let mut d = driver();
    d.screen.controls = vec![
        control("Sign in", (10, 95, 100, 30)),
        control("Back", (360, 60, 30, 30)),
    ];
    let scene = d.scene().expect("scene").expect("some");
    let entries: Vec<serde_json::Value> = serde_json::from_str(&scene).expect("json");
    let targets: Vec<&str> = entries
        .iter()
        .filter_map(|e| e["target"].as_str())
        .collect();
    assert_eq!(targets.iter().filter(|t| **t == "text:Sign in").count(), 1);
    assert!(targets.contains(&"text:Back"), "{targets:?}");
}

/// A label with its field drawn well to the right: the click lands in
/// the drawn box, not a label-height past the label's end, in the gap.
#[test]
fn typing_beside_a_label_lands_in_the_box_drawn_there() {
    let mut frame = blank_frame();
    let grey = image::Rgba([140, 140, 140, 255]);
    let (x0, y0, w, h) = (220u32, 14u32, 160u32, 28u32);
    for x in x0..x0 + w {
        frame.put_pixel(x, y0, grey);
        frame.put_pixel(x, y0 + h - 1, grey);
    }
    for y in y0..y0 + h {
        frame.put_pixel(x0, y, grey);
        frame.put_pixel(x0 + w - 1, y, grey);
    }
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![frame]),
        FakeOcr::with_lines(login_lines()),
    );
    d.type_text(&anchor("User name"), "ada").expect("types");
    let (cx, cy) = d.screen.clicks[0];
    assert!(
        (290..=310).contains(&cx) && (24..=32).contains(&cy),
        "{cx},{cy}"
    );
}

/// A host terminal's field: a white fill with no border on the line under
/// its label, on a grey screen (#846). Nothing is drawn beside the label,
/// so typing goes straight into the field below - never onto the protected
/// text beside the label, which a real terminal answers by locking.
#[test]
fn typing_by_a_label_with_its_field_filled_in_below_lands_in_that_field() {
    let mut frame = RgbaImage::from_pixel(400, 200, image::Rgba([240, 240, 240, 255]));
    for y in 22..32 {
        for i in 0..8 {
            frame.put_pixel(22 + i * 6, y, image::Rgba([20, 20, 20, 255]));
        }
    }
    for y in 39..57 {
        for x in 20..100 {
            frame.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
        }
    }
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![frame]),
        FakeOcr::with_lines(vec![OcrLine::new("BelDat", (20, 20, 54, 14))]),
    );
    assert!(
        d.field_below_label(&anchor("BelDat")).expect("asks"),
        "the recorder is told the field is below, so the trace says so"
    );
    d.type_text(&anchor("BelDat"), "120345678").expect("types");
    let (cx, cy) = d.screen.clicks[0];
    assert!(
        (20..30).contains(&cx) && (39..57).contains(&cy),
        "the click lands on the white field's first character: {cx},{cy}"
    );
    // A click recorded below the label goes there too, not onto the label.
    d.screen.clicks.clear();
    d.invoke(&anchor("BelDat").with_relation(Some("below".into())))
        .expect("clicks");
    let (cx, cy) = d.screen.clicks[0];
    assert!(
        (20..30).contains(&cx) && (39..57).contains(&cy),
        "a click below the label enters the field: {cx},{cy}"
    );
}

fn desktop() -> RgbaImage {
    let mut frame = RgbaImage::from_pixel(640, 360, image::Rgba([30, 30, 30, 255]));
    let (x, y, pane, gap) = (12, 334, 7, 2);
    for (dx, dy) in [
        (0, 0),
        (pane + gap, 0),
        (0, pane + gap),
        (pane + gap, pane + gap),
    ] {
        for px in x + dx..x + dx + pane {
            for py in y + dy..y + dy + pane {
                frame.put_pixel(px, py, image::Rgba([240, 240, 240, 255]));
            }
        }
    }
    frame
}

#[test]
fn start_icon_is_grounded_without_fabricating_ocr_evidence() {
    let frame = desktop();
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![frame]),
        FakeOcr::with_lines(vec![OcrLine::new("ERGO - Desktop Viewer", (8, 4, 200, 20))]),
    );
    d.launch("", "Desktop Viewer", Duration::ZERO)
        .expect("vision");
    let scene: serde_json::Value =
        serde_json::from_str(&d.scene().expect("vision").expect("vision")).expect("vision");
    assert_eq!(scene[0]["label"], start::LABEL);
    assert_eq!(scene[0]["source"], "visual_icon");
    assert_eq!(scene[1]["actionable"], false, "title is not a button");
    assert!(!d.surface_text().expect("vision").contains(start::LABEL));
    let mut second = anchor(start::LABEL);
    second.nth = Some(2);
    assert!(!d.element_exists(&second).expect("vision"));
}

#[test]
fn damaged_start_icon_never_falls_back_to_ocr_or_clicks() {
    let mut frame = desktop();
    for y in 334..341 {
        for x in 12..19 {
            frame.put_pixel(x, y, image::Rgba([30, 30, 30, 255]));
        }
    }
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![frame]),
        FakeOcr::with_lines(vec![OcrLine::new(start::LABEL, (8, 4, 200, 20))]),
    );
    assert!(!d.element_exists(&anchor(start::LABEL)).expect("vision"));
    let error = d.invoke(&anchor(start::LABEL)).expect_err("damaged icon");
    assert!(error.to_string().contains("unavailable"));
    // What is left of the logo may still be offered as an unnamed icon,
    // never as the Start button nor as OCR text claiming to be it.
    let scene = d.scene().expect("vision").expect("vision");
    assert!(!scene.contains(start::LABEL), "{scene}");
    assert!(d.screen.clicks.is_empty());
}

#[test]
fn field_report_start_glyph_is_recognized_at_multiple_scales() {
    // Only the unlabeled Windows glyph is retained from the field image.
    let glyph = image::load_from_memory(include_bytes!("../../fixtures/windows-start.png"))
        .expect("Start glyph fixture")
        .to_rgba8();
    for scale in [1, 2, 3] {
        let glyph = image::imageops::resize(
            &glyph,
            glyph.width() * scale,
            glyph.height() * scale,
            image::imageops::FilterType::Nearest,
        );
        let mut frame =
            RgbaImage::from_pixel(640 * scale, 360 * scale, image::Rgba([30, 30, 30, 255]));
        image::imageops::overlay(&mut frame, &glyph, 12 * scale as i64, 330 * scale as i64);
        let rect = start::locate(&frame).expect("field glyph recognized");
        assert!(rect.0 >= 12 * scale as i32 && rect.0 < 30 * scale as i32);
        assert!(rect.1 >= 330 * scale as i32 && rect.1 < 350 * scale as i32);
        assert!(VisionAppDriver::with_parts(
            FakeScreen::with_frames(vec![frame]),
            FakeOcr::default()
        )
        .read_text(&anchor(start::LABEL))
        .is_err());
    }
}

#[test]
fn typing_clicks_right_of_the_label_then_types() {
    let mut d = driver();
    d.type_text(&anchor("User name"), "ada").expect("types");
    // Label ends at x=110, height 16 → click lands one text-height right.
    assert_eq!(d.screen.clicks, vec![(126, 28)]);
    assert_eq!(d.screen.typed, vec!["ada".to_string()]);
}

/// Plan 15, finding 15: kitchensink's "Double click to edit" failed
/// with "double-click is not supported by this driver". Both act ON
/// the text, like a click.
#[test]
fn double_and_right_clicks_land_on_the_text() {
    let mut d = driver();
    d.double_click(&anchor("Sign in")).expect("double-clicks");
    d.context_click(&anchor("Password")).expect("right-clicks");
    assert_eq!(d.screen.double_clicks, vec![(55, 110)]);
    assert_eq!(d.screen.right_clicks, vec![(60, 68)]);
    assert!(d.screen.clicks.is_empty(), "not two single clicks");
}

#[test]
fn a_line_splits_where_its_words_stand_controls_apart() {
    // A keypad row: four 17px glyphs about 80px apart.
    let keypad = [
        (40, 300, 10, 17),
        (118, 300, 10, 17),
        (196, 300, 10, 17),
        (272, 300, 12, 17),
    ];
    assert_eq!(split_at_gaps(&keypad), vec![0..1, 1..2, 2..3, 3..4]);
    // Running text: words a fraction of a height apart stay one line.
    let phrase = [(20, 20, 40, 16), (66, 20, 30, 16), (102, 20, 50, 16)];
    assert_eq!(split_at_gaps(&phrase), vec![0..3]);
    // A label and its value across a form's column gap come apart.
    let row = [(20, 60, 50, 16), (76, 60, 30, 16), (300, 60, 60, 16)];
    assert_eq!(split_at_gaps(&row), vec![0..2, 2..3]);
    assert!(split_at_gaps(&[]).is_empty());
}

/// Calculator's `×` as OCR reads it: `X`. The author writes the symbol
/// the key shows, and it must still be found - but never on the
/// caption's close button, and a letter never stands in for a digit.
#[test]
fn keypad_symbols_match_what_ocr_reads_them_as() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            // The caption buttons as OCR read them live: maximize's
            // square as `O`, close as `X`. Matched first, top to bottom,
            // the close button shut Calculator.
            OcrLine::new("O", (350, 10, 11, 11)),
            OcrLine::new("X", (390, 9, 16, 14)),
            // The keys above the digits: `1/x` and the italic `x` of
            // `x²`, both read before the keypad, top to bottom.
            OcrLine::new("1x", (44, 52, 14, 13)),
            OcrLine::new("x", (118, 52, 18, 16)),
            OcrLine::new("X", (200, 60, 12, 16)),
            // Calculator's `9`, misread.
            OcrLine::new("O", (100, 120, 12, 16)),
        ]),
    );
    assert_eq!(
        d.resolve(&anchor("×")).expect("reads").map(|h| h.rect),
        Some((200, 60, 12, 16))
    );
    assert!(d.resolve(&anchor("0")).expect("reads").is_none());
    assert!(
        d.resolve(&anchor("1")).expect("reads").is_none(),
        "`1` is not `1/x`"
    );
}

/// OCR read Calculator's maximize box as a literal `0`, above the
/// keypad, so `Click the "0" button` maximised the window mid-flow.
#[test]
fn the_window_caption_buttons_are_never_a_target() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            OcrLine::new("Calculator", (26, 8, 70, 14)),
            OcrLine::new("0", (250, 9, 15, 13)),
            OcrLine::new("0", (125, 140, 10, 14)),
        ]),
    );
    assert_eq!(
        d.resolve(&anchor("0")).expect("reads").map(|h| h.rect),
        Some((125, 140, 10, 14))
    );
    assert!(
        d.resolve(&anchor("Calculator")).expect("reads").is_some(),
        "a word in the caption band is still text"
    );
}

/// An engine that sees Calculator's `1` only at three times the size,
/// as `I`, and remembers which scales it was asked for.
struct CloserStill {
    first: Vec<OcrLine>,
    at_3x: Vec<OcrLine>,
    scales: Vec<u32>,
}

impl OcrEngine for CloserStill {
    fn recognize(&mut self, _frame: &RgbaImage) -> Result<Vec<OcrLine>, DriverError> {
        Ok(self.first.clone())
    }
    fn recognize_closer(
        &mut self,
        _frame: &RgbaImage,
        scale: u32,
    ) -> Result<Vec<OcrLine>, DriverError> {
        self.scales.push(scale);
        Ok(if scale == 3 {
            self.at_3x.clone()
        } else {
            self.first.clone()
        })
    }
}

/// Calculator's `1` was too thin to be found at screen size, found at
/// twice it in one framing and only at three times - as `I` - in
/// another. Closer looks are taken only on a miss, and an unchanged
/// frame is not read twice.
#[test]
fn a_target_missed_at_screen_size_is_found_on_a_closer_look() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        CloserStill {
            first: vec![OcrLine::new("2", (120, 100, 10, 17))],
            at_3x: vec![
                OcrLine::new("I", (40, 100, 6, 17)),
                OcrLine::new("2", (120, 100, 10, 17)),
            ],
            scales: Vec::new(),
        },
    );
    d.invoke(&anchor("1")).expect("clicks the 1");
    assert_eq!(d.screen.clicks, vec![(43, 108)]);
    assert_eq!(d.ocr.scales, vec![2, 3]);
    d.invoke(&anchor("1")).expect("clicks the 1 again");
    d.invoke(&anchor("2")).expect("clicks the 2");
    assert_eq!(
        d.ocr.scales,
        vec![2, 3],
        "the same frame is not read again, and a hit needs no closer look"
    );
}

/// A terminal's status bar, as Windows OCR listed it: `Status` and
/// `aktiv` apart, another line between them. The page still shows the
/// words of one line together.
#[test]
fn page_text_puts_a_lines_pieces_back_together() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            OcrLine::new("Status", (10, 300, 60, 16)),
            OcrLine::new("PF5 PF9", (10, 260, 70, 16)),
            OcrLine::new("bereit", (90, 301, 50, 16)),
        ]),
    );
    let text = d.surface_text().expect("reads");
    assert!(
        flowproof_driver::ocr_text_contains(&text, "Status bereit"),
        "{text}"
    );
}

/// A terminal's 9px Courier read `XE30` at screen size and `XB30`
/// enlarged. Small text is read again, three times the size, and that
/// reading leads; the screen-size reading stays behind it.
#[test]
fn small_text_is_read_enlarged_and_that_reading_leads() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        CloserStill {
            first: vec![OcrLine::new("XE30", (40, 100, 36, 9))],
            at_3x: vec![OcrLine::new("XB30", (40, 100, 36, 9))],
            scales: Vec::new(),
        },
    );
    let text = d.surface_text().expect("reads");
    let (enlarged, first) = (text.find("XB30"), text.find("XE30"));
    assert!(enlarged.is_some() && enlarged < first, "{text}");
    assert_eq!(d.ocr.scales, vec![3]);
}

#[test]
fn ordinary_text_is_read_once() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        CloserStill {
            first: vec![OcrLine::new("XB30", (40, 100, 48, 12))],
            at_3x: Vec::new(),
            scales: Vec::new(),
        },
    );
    assert!(d.surface_text().expect("reads").contains("XB30"));
    assert!(d.ocr.scales.is_empty(), "12px text needs no second look");
}

/// OCR read Calculator's Keep-on-top icon, beside "Standard", as `5`,
/// and missed the `5` key at screen size. The key is looked for closer
/// before the `5` inside the phrase may stand in for it.
#[test]
fn a_short_anchor_prefers_a_key_found_closer_to_a_glyph_inside_a_phrase() {
    let header = OcrLine::new("E Standard 5", (20, 48, 140, 17));
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        CloserStill {
            first: vec![header.clone()],
            at_3x: vec![header, OcrLine::new("5", (124, 140, 10, 14))],
            scales: Vec::new(),
        },
    );
    d.invoke(&anchor("5")).expect("clicks the 5 key");
    assert_eq!(d.screen.clicks, vec![(129, 147)]);
}

#[test]
fn pressing_a_symbol_types_it() {
    let mut d = driver();
    d.press_key("*", &[]).expect("presses");
    d.press_key("Enter", &[]).expect("presses");
    d.press_key("a", &[KeyMod::Ctrl]).expect("presses");
    assert_eq!(d.screen.typed, vec!["*"]);
    assert_eq!(
        d.screen.keys,
        vec![
            ("Enter".to_string(), vec![]),
            ("a".to_string(), vec![KeyMod::Ctrl])
        ]
    );
}

#[test]
fn keystrokes_for_a_calculation_are_keyed_by_their_operands() {
    type D = VisionAppDriver<FakeScreen, FakeOcr>;
    // Calculator shows `42` for `12+30=`, never `1230`: no key, no
    // false "never appeared".
    assert!(D::readback_keys("12+30=").is_empty());
    assert_eq!(D::readback_keys("1234*5678="), vec!["1234", "5678"]);
    // Text keeps its keys across the punctuation it carries.
    assert_eq!(
        D::readback_keys("slow.typing@email.com"),
        vec!["slowty", "emailc"]
    );
    assert_eq!(D::readback_keys("ORD-1234"), vec!["ord1234"]);
}

/// Typed `5,00` on a terminal screen read back as `5, oo`: the value
/// arrived, and is counted as on screen.
#[test]
fn a_typed_value_read_with_look_alike_glyphs_is_counted() {
    type D = VisionAppDriver<FakeScreen, FakeOcr>;
    let lines = vec![OcrLine::new("Betrag 5, oo", (20, 20, 140, 16))];
    let keys = D::readback_keys("5,00");
    assert_eq!(D::key_count(&lines, &keys[0]), 1);
}

/// A keypad row OCR'd as one line: the model reaches the `8` in
/// `7 8 9 x` by a point along the line. That used to be refused as
/// "clicking at an offset is not supported by this driver".
#[test]
fn click_at_lands_at_that_fraction_of_the_text() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![OcrLine::new("7 8 9 x", (20, 60, 300, 40))]),
    );
    d.click_at(&anchor("7 8 9 x"), 37.5, 50.0).expect("clicks");
    assert_eq!(d.screen.clicks, vec![(133, 80)]);
}

/// A screen whose second frame is the first with a block drawn: what
/// clicking "Sign in" leads to, when the click is taken.
fn checked_click_screen(swallow: usize) -> FakeScreen {
    let before = blank_frame();
    let mut after = before.clone();
    for x in 200..240 {
        for y in 150..190 {
            after.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
        }
    }
    FakeScreen {
        advance_on_click: Some((20, 100, 70, 20)),
        click_wait: Duration::from_millis(20),
        swallow_clicks: swallow,
        ..FakeScreen::with_frames(vec![before, after])
    }
}

#[test]
fn a_click_the_screen_answers_is_made_once() {
    let mut d =
        VisionAppDriver::with_parts(checked_click_screen(0), FakeOcr::with_lines(login_lines()));
    d.invoke(&anchor("Sign in")).expect("clicks");
    assert_eq!(d.screen.clicks.len(), 1);
}

/// Over Citrix a click can go nowhere; a computer-use model sees
/// nothing happened and clicks again, and so does vision - once.
#[test]
fn a_click_that_changed_nothing_is_made_once_more() {
    let mut d =
        VisionAppDriver::with_parts(checked_click_screen(1), FakeOcr::with_lines(login_lines()));
    d.invoke(&anchor("Sign in")).expect("clicks");
    assert_eq!(d.screen.clicks.len(), 2);
    assert_eq!(d.screen.current, 1, "the second click was taken");
}

/// `0` on a Calculator showing 0 changes nothing, rightly: one retry,
/// then the step goes on rather than failing.
#[test]
fn a_click_that_rightly_changes_nothing_is_retried_once_and_does_not_fail() {
    let mut d =
        VisionAppDriver::with_parts(checked_click_screen(5), FakeOcr::with_lines(login_lines()));
    d.invoke(&anchor("Sign in")).expect("goes on");
    assert_eq!(d.screen.clicks.len(), 2);
}

#[test]
fn a_blinking_caret_is_not_a_click_answered_but_a_ticked_box_is() {
    let before = blank_frame();
    let mut caret = before.clone();
    for y in 40..60 {
        caret.put_pixel(100, y, image::Rgba([0, 0, 0, 255]));
        caret.put_pixel(101, y, image::Rgba([0, 0, 0, 255]));
    }
    assert!(only_caret_differs(&before, &caret));
    let mut tick = before.clone();
    for i in 0..8 {
        tick.put_pixel(30 + i, 30 + i, image::Rgba([0, 0, 0, 255]));
    }
    assert!(
        !only_caret_differs(&before, &tick),
        "a few pixels of tick still count"
    );
}

#[test]
fn invoke_clicks_the_text_itself() {
    let mut d = driver();
    d.invoke(&anchor("Sign in")).expect("clicks");
    assert_eq!(d.screen.clicks, vec![(55, 110)]);
}

#[test]
fn exact_match_beats_prefix_match() {
    let mut d = driver();
    // "Sign in" matches both "Sign in" and "Sign in with SSO" — the
    // exact line must win.
    let rect = d
        .element_rect(&anchor("Sign in"))
        .expect("resolves")
        .expect("found");
    assert_eq!(rect, (20, 100, 70, 20));
    // Prefix matching still works when no exact line exists.
    assert!(d.element_exists(&anchor("Sign in with")).expect("walks"));
}

/// File Explorer, pixels only: the folder read with OCR's spaces after
/// its underscores, and a file whose name starts with the folder's. The
/// folder is the whole match, and the file must not be clicked for it.
#[test]
fn a_name_ocr_broke_after_its_underscores_beats_a_longer_name_it_begins() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            OcrLine::new("ssis_pc_data.dtproj", (20, 20, 120, 12)),
            OcrLine::new("ssis_ pc_ data", (20, 60, 64, 12)),
        ]),
    );
    let rect = d
        .element_rect(&anchor("ssis_pc_data"))
        .expect("resolves")
        .expect("found");
    assert_eq!(rect, (20, 60, 64, 12));
    // The file is still found by its own name.
    let file = d
        .element_rect(&anchor("ssis_pc_data.dtproj"))
        .expect("resolves")
        .expect("found");
    assert_eq!(file, (20, 20, 120, 12));
}

/// File Explorer, pixels only: "Home" in the breadcrumb and again in the
/// navigation pane. The scene names each by its place, and the ordinal
/// it gives the lower one is the one resolution clicks.
#[test]
fn a_text_shown_twice_is_offered_by_ordinal_and_that_ordinal_clicks_it() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            OcrLine::new("Home", (20, 160, 40, 14)),
            OcrLine::new("Home", (200, 60, 40, 14)),
            OcrLine::new("Search Home", (400, 60, 90, 14)),
        ]),
    );
    let scene = d.scene().expect("scene").expect("some");
    let entries: Vec<serde_json::Value> = serde_json::from_str(&scene).expect("json");
    let target = |x: i64| {
        entries
            .iter()
            .find(|e| e["rect"][0] == x)
            .and_then(|e| e["target"].as_str())
            .expect("listed")
            .to_string()
    };
    assert_eq!(target(200), "text:Home");
    assert_eq!(target(20), "nth:2:text:Home");
    assert_eq!(target(400), "text:Search Home");
    d.invoke(&anchor("Home").with_nth(Some(2))).expect("clicks");
    let (x, y) = d.screen.clicks[0];
    assert!((20..60).contains(&x) && (160..174).contains(&y), "{x},{y}");
}

#[test]
fn nth_disambiguates_in_reading_order() {
    let mut d = VisionAppDriver::with_parts(
        FakeScreen::with_frames(vec![blank_frame()]),
        FakeOcr::with_lines(vec![
            OcrLine::new("Amount", (20, 20, 60, 16)),
            OcrLine::new("Amount", (20, 60, 60, 16)),
        ]),
    );
    let second = anchor("Amount").with_nth(Some(2));
    let rect = d.element_rect(&second).expect("resolves").expect("found");
    assert_eq!(rect.1, 60);
}

#[test]
fn explicit_relation_overrides_the_default() {
    let mut d = driver();
    let below = anchor("User name").with_relation(Some("below".into()));
    d.type_text(&below, "x").expect("types");
    // One and a half label-heights below its bottom edge (20 + 16 + 24).
    assert_eq!(d.screen.clicks, vec![(65, 60)]);
}

#[test]
fn surface_and_scene_expose_the_ocr_lines() {
    let mut d = driver();
    let surface = d.surface_text().expect("surface");
    assert!(surface.contains("Password") && surface.contains("Sign in"));
    let scene = d.scene().expect("scene").expect("json");
    assert!(scene.contains(r#""target":"text:Sign in""#));
    assert!(scene.contains("\"rect\""));
}

#[test]
fn unmatched_anchor_is_a_clean_error() {
    let mut d = driver();
    let err = d
        .invoke(&anchor("Logout"))
        .expect_err("no such text on screen");
    assert!(err.to_string().contains("no OCR line or word matches"));
}

/// A recorded clear is `type_text("")` with replace. Live, that left the
/// old value selected and the next step saw it still there.
#[test]
fn typing_nothing_deletes_the_selection() {
    let mut d = driver();
    d.type_text(&anchor("User name"), "").expect("clears");
    assert_eq!(
        d.screen.keys,
        vec![
            ("a".to_string(), vec![KeyMod::Ctrl]),
            ("Delete".to_string(), vec![])
        ]
    );
    assert!(d.screen.typed.is_empty());
}

#[test]
fn clear_selects_all_then_deletes() {
    let mut d = driver();
    d.clear_text(&anchor("Password")).expect("clears");
    assert_eq!(
        d.screen.keys,
        vec![
            ("a".to_string(), vec![KeyMod::Ctrl]),
            ("Delete".to_string(), vec![])
        ]
    );
}
