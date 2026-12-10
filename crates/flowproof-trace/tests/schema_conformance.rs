//! Keeps the serde types, the JSON Schema, and the fixture trace in
//! agreement: every fixture line must parse into the typed model, validate
//! against the schema, and survive a serialize round-trip that still
//! validates.

use flowproof_trace::TraceLine;

const SCHEMA: &str = include_str!("../schema/trace-v1.schema.json");
const FIXTURE: &str = include_str!("fixtures/sample.trace.jsonl");

fn validator() -> jsonschema::Validator {
    let schema: serde_json::Value = serde_json::from_str(SCHEMA).expect("schema is valid JSON");
    jsonschema::validator_for(&schema).expect("schema compiles")
}

#[test]
fn fixture_lines_parse_and_validate() {
    let validator = validator();
    let mut lines = FIXTURE.lines().filter(|l| !l.trim().is_empty());

    let header_line = lines.next().expect("fixture has a header line");
    let header = TraceLine::parse(header_line).expect("header parses");
    assert!(matches!(header, TraceLine::Header(_)));

    let mut steps = 0;
    for line in std::iter::once(header_line).chain(lines) {
        let raw: serde_json::Value = serde_json::from_str(line).expect("line is JSON");
        assert!(
            validator.validate(&raw).is_ok(),
            "fixture line failed schema validation: {:?}",
            validator.iter_errors(&raw).next()
        );

        let parsed = TraceLine::parse(line).expect("line parses into typed model");
        if matches!(parsed, TraceLine::Step(_)) {
            steps += 1;
        }

        // Round-trip: what we serialize must still satisfy the schema.
        let reserialized = serde_json::to_value(&parsed).expect("typed model serializes");
        assert!(
            validator.validate(&reserialized).is_ok(),
            "round-tripped line failed schema validation: {:?}",
            validator.iter_errors(&reserialized).next()
        );
        let reparsed: TraceLine =
            serde_json::from_value(reserialized).expect("round-trip reparses");
        assert_eq!(reparsed, parsed);
    }
    // s0003 carries an api request body + headers with raw ${VAR} refs;
    // s0002 (headerless GET) proves the backward-compat default path.
    // s0004/s0005 are the text and COUNTED capture readings and s0006 is
    // `set_checked` - the three action types the schema did not list, which
    // is exactly why this fixture has to carry one of each: the enum was
    // wrong for as long as nothing here exercised them.
    assert_eq!(steps, 6, "fixture should contain six steps");
}

/// `observed` is closed like the rest of a step: a fingerprint validates and
/// round-trips, an unknown key inside it does not validate.
#[test]
fn observed_fingerprint_validates_and_round_trips() {
    let validator = validator();
    let line = r##"{"id":"s0001","intent":"Pick the make","action":{"type":"click","params":{}},"selectors":[{"tier":"native_id","provenance":"web","payload":{"css":"#make"}}],"sync":{"pre":[],"post":[]},"artifacts":{},"observed":{"fingerprint":{"kind":"select","name":"make","label":"Make","title":"Enter Vehicle Data"}}}"##;
    let raw: serde_json::Value = serde_json::from_str(line).expect("JSON");
    assert!(
        validator.validate(&raw).is_ok(),
        "{:?}",
        validator.iter_errors(&raw).next()
    );
    let parsed = TraceLine::parse(line).expect("parses");
    assert_eq!(serde_json::to_value(&parsed).expect("serializes"), raw);

    let mut unknown = raw;
    unknown["observed"]["fingerprint"]["value"] = "4711".into();
    assert!(
        validator.validate(&unknown).is_err(),
        "a value field is not part of the fingerprint"
    );
}

/// #906: a page check's `found_in` names a control, never what it showed.
#[test]
fn observed_found_in_names_a_control_not_its_text() {
    let validator = validator();
    // A step shape the schema accepts today; `found_in` is what is tested.
    let line = r##"{"id":"s0001","intent":"Save","action":{"type":"click","params":{}},"selectors":[{"tier":"native_id","provenance":"sap-com","payload":{"id":"wnd[0]/tbar[0]/btn[11]"}}],"sync":{"pre":[],"post":[]},"artifacts":{},"observed":{"found_in":{"id":"wnd[0]/sbar","kind":"GuiStatusbar"}}}"##;
    let raw: serde_json::Value = serde_json::from_str(line).expect("JSON");
    assert!(
        validator.validate(&raw).is_ok(),
        "{:?}",
        validator.iter_errors(&raw).next()
    );
    let parsed = TraceLine::parse(line).expect("parses");
    assert_eq!(serde_json::to_value(&parsed).expect("serializes"), raw);

    for (key, bad) in [
        ("id", "Order 4711 has been saved"),
        ("kind", "Gui Statusbar"),
        ("id", ""),
    ] {
        let mut wrong = raw.clone();
        wrong["observed"]["found_in"][key] = bad.into();
        assert!(validator.validate(&wrong).is_err(), "{key}: {bad:?}");
    }
    let mut extra = raw;
    extra["observed"]["found_in"]["text"] = "has been saved".into();
    assert!(validator.validate(&extra).is_err(), "no text field");
}

/// A dropdown step's `selected_options` is the text of each option it left
/// selected: a non-empty list of non-empty strings, absent otherwise.
#[test]
fn observed_selected_options_are_the_chosen_options_text() {
    let validator = validator();
    let line = r##"{"id":"s0001","intent":"Select 3000000 from the \"id:insurancesum\" field","action":{"type":"type_text","params":{"text":"3000000"}},"selectors":[{"tier":"native_id","provenance":"web","payload":{"css":"#insurancesum"}}],"sync":{"pre":[],"post":[]},"artifacts":{},"observed":{"fingerprint":{"kind":"select"},"selected_options":["3.000.000,00"]}}"##;
    let raw: serde_json::Value = serde_json::from_str(line).expect("JSON");
    assert!(
        validator.validate(&raw).is_ok(),
        "{:?}",
        validator.iter_errors(&raw).next()
    );
    let parsed = TraceLine::parse(line).expect("parses");
    assert_eq!(serde_json::to_value(&parsed).expect("serializes"), raw);

    for bad in [
        serde_json::json!([]),
        serde_json::json!([""]),
        serde_json::json!("3.000.000,00"),
        serde_json::json!(["x".repeat(201)]),
    ] {
        let mut wrong = raw.clone();
        wrong["observed"]["selected_options"] = bad.clone();
        assert!(validator.validate(&wrong).is_err(), "{bad}");
    }
}

/// #912: a UI5 control's class validates and round-trips; anything that is
/// not a dotted class name (free text could carry a value) does not validate.
#[test]
fn fingerprint_ui5_type_is_a_class_name() {
    let validator = validator();
    let line = r##"{"id":"s0001","intent":"Click \"Procurement Overview\"","action":{"type":"click","params":{}},"selectors":[{"tier":"native_id","provenance":"web","payload":{"css":"#__tile5"}}],"sync":{"pre":[],"post":[]},"artifacts":{},"observed":{"fingerprint":{"kind":"a[role=link]","label":"Procurement Overview Tile","ui5_type":"sap.m.GenericTile"}}}"##;
    let raw: serde_json::Value = serde_json::from_str(line).expect("JSON");
    assert!(
        validator.validate(&raw).is_ok(),
        "{:?}",
        validator.iter_errors(&raw).next()
    );
    let parsed = TraceLine::parse(line).expect("parses");
    assert_eq!(serde_json::to_value(&parsed).expect("serializes"), raw);

    for bad in ["Procurement Overview", "sap..m", "sap.m.Tile 4711", ""] {
        let mut wrong = raw.clone();
        wrong["observed"]["fingerprint"]["ui5_type"] = bad.into();
        assert!(
            validator.validate(&wrong).is_err(),
            "{bad:?} is not a class"
        );
    }
}

/// Every trace committed under `examples/` validates against the schema.
/// The schema once required at least one selector, which all 11 of them broke
/// on their page checks, key presses and launches - the format's own docs
/// say those steps have none - and nothing here noticed.
#[test]
fn every_example_trace_validates() {
    fn traces(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("examples dir is readable") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                traces(&path, out);
            } else if path.to_string_lossy().ends_with(".trace.jsonl") {
                out.push(path);
            }
        }
    }
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut files = Vec::new();
    traces(&examples, &mut files);
    assert!(
        !files.is_empty(),
        "no example traces under {}",
        examples.display()
    );
    let validator = validator();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("trace is readable");
        for (n, line) in text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
        {
            let raw: serde_json::Value = serde_json::from_str(line).expect("line is JSON");
            assert!(
                validator.validate(&raw).is_ok(),
                "{}:{}: {:?}",
                file.display(),
                n + 1,
                validator.iter_errors(&raw).next()
            );
        }
    }
}

/// The steps that act on no element record no selectors.
#[test]
fn steps_without_a_target_have_no_selectors() {
    let validator = validator();
    for action in [
        r#"{"type":"assert","params":{"kind":"element_state","expect":{"scope":"surface","timeout_ms":10000,"value_contains":"Order saved"}}}"#,
        r#"{"type":"press_key","params":{"key":"Enter","modifiers":[]}}"#,
    ] {
        let line = format!(
            r#"{{"id":"s0001","intent":"x","action":{action},"selectors":[],"sync":{{"pre":[],"post":[]}},"artifacts":{{}}}}"#
        );
        let raw: serde_json::Value = serde_json::from_str(&line).expect("JSON");
        assert!(
            validator.validate(&raw).is_ok(),
            "{action}: {:?}",
            validator.iter_errors(&raw).next()
        );
    }
}

#[test]
fn unsupported_version_is_rejected() {
    let bad = FIXTURE
        .lines()
        .next()
        .expect("header line")
        .replace("\"version\":1", "\"version\":99");
    assert!(TraceLine::parse(&bad).is_err());
}

const MULTI_FIXTURE: &str = include_str!("fixtures/multi.trace.jsonl");

/// The multi-surface trace shape: a `multi` sentinel header whose `apps`
/// map carries the real surfaces, and steps attributed to a surface by
/// name. The `legacy` surface exercises `command` + `geometry`, which the
/// schema's app object refused before app_info was factored out — a
/// `windows` flow's header failed validation for as long as nothing here
/// carried one. The final step carries NO surface (out-of-band asserts
/// need no UI), proving the field is optional per step, not per trace.
#[test]
fn multi_surface_fixture_lines_parse_and_validate() {
    let validator = validator();
    let mut surfaces = Vec::new();
    for (i, line) in MULTI_FIXTURE
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
    {
        let raw: serde_json::Value = serde_json::from_str(line).expect("line is JSON");
        assert!(
            validator.validate(&raw).is_ok(),
            "multi fixture line {} failed schema validation: {:?}",
            i + 1,
            validator.iter_errors(&raw).next()
        );
        let parsed = TraceLine::parse(line).expect("line parses into typed model");
        match &parsed {
            TraceLine::Header(header) => {
                assert_eq!(header.app.name, "multi");
                assert_eq!(header.apps.len(), 3, "gui, portal, legacy");
                let legacy = &header.apps["legacy"];
                assert!(legacy.command.is_some() && legacy.geometry.is_some());
            }
            TraceLine::Step(step) => surfaces.push(step.surface.clone()),
        }
        // Round-trip: what we serialize must still satisfy the schema and
        // reparse identically — surface attribution intact.
        let reserialized = serde_json::to_value(&parsed).expect("typed model serializes");
        assert!(
            validator.validate(&reserialized).is_ok(),
            "round-tripped multi line failed schema validation: {:?}",
            validator.iter_errors(&reserialized).next()
        );
        let reparsed: TraceLine =
            serde_json::from_value(reserialized).expect("round-trip reparses");
        assert_eq!(reparsed, parsed);
    }
    assert_eq!(
        surfaces,
        vec![
            Some("gui".to_string()),
            Some("gui".to_string()),
            Some("portal".to_string()),
            None
        ],
        "steps carry their surface; the out-of-band assert carries none"
    );
}

/// A single-surface trace serializes byte-identically to before `apps`
/// and `surface` existed: the additive fields leave no key behind when
/// unset, so nothing rewrites what correct means for existing cassettes.
#[test]
fn single_surface_traces_serialize_without_the_new_keys() {
    for line in FIXTURE.lines().filter(|l| !l.trim().is_empty()) {
        let parsed = TraceLine::parse(line).expect("line parses");
        let reserialized = serde_json::to_string(&parsed).expect("typed model serializes");
        assert!(
            !reserialized.contains("\"apps\"") && !reserialized.contains("\"surface\""),
            "unset additive fields must leave no key: {reserialized}"
        );
    }
}

#[test]
fn embedded_agent_segment_round_trips_and_requires_its_cassette() {
    let validator = validator();
    let mut step: serde_json::Value =
        serde_json::from_str(FIXTURE.lines().nth(1).expect("sample step")).expect("JSON");
    step["surface"] = serde_json::json!("assistant");
    step["action"] = serde_json::json!({"type":"agent_run","params":{"steps":[{"prompt":"hi"}],"cassette":{"app":"agent","cassette":{"turns":[]}}}});
    assert!(validator.is_valid(&step));
    let parsed: TraceLine = serde_json::from_value(step.clone()).expect("agent segment parses");
    assert_eq!(serde_json::to_value(parsed).expect("serialize"), step);
    step["action"]["params"]
        .as_object_mut()
        .expect("params")
        .remove("cassette");
    assert!(!validator.is_valid(&step));
}

const GUARDED_FIXTURE: &str = include_str!("fixtures/guarded.trace.jsonl");

/// A step recorded inside a `when:` carries the block's condition as a
/// guard with its own selector ladder; a step outside any block carries
/// none and serializes exactly as before the field existed.
#[test]
fn guarded_fixture_lines_parse_and_validate() {
    let validator = validator();
    let mut guarded = 0;
    for line in GUARDED_FIXTURE.lines().filter(|l| !l.trim().is_empty()) {
        let raw: serde_json::Value = serde_json::from_str(line).expect("line is JSON");
        assert!(
            validator.validate(&raw).is_ok(),
            "fixture line failed schema validation: {:?}",
            validator.iter_errors(&raw).next()
        );
        let parsed = TraceLine::parse(line).expect("line parses into typed model");
        if let TraceLine::Step(step) = &parsed {
            if let Some(guard) = step.guards.first() {
                guarded += 1;
                assert_eq!((guard.id.as_str(), guard.selectors.len()), ("g0001", 1));
                assert_eq!(guard.expect["timeout_ms"], 0, "a condition never waits");
            }
        }
        let reserialized = serde_json::to_value(&parsed).expect("typed model serializes");
        assert_eq!(
            serde_json::from_value::<TraceLine>(reserialized).ok(),
            Some(parsed)
        );
    }
    assert_eq!(guarded, 1, "one guarded step, one plain step with no field");
}

const REPEAT_FIXTURE: &str = include_str!("fixtures/repeat.trace.jsonl");

/// Every pass of one `repeat:` shares the loop id and numbers its pass;
/// the step after the loop carries nothing and serializes as before.
#[test]
fn repeat_fixture_lines_parse_and_validate() {
    let validator = validator();
    let mut passes = Vec::new();
    for line in REPEAT_FIXTURE.lines().filter(|l| !l.trim().is_empty()) {
        let raw: serde_json::Value = serde_json::from_str(line).expect("line is JSON");
        assert!(
            validator.validate(&raw).is_ok(),
            "fixture line failed schema validation: {:?}",
            validator.iter_errors(&raw).next()
        );
        let parsed = TraceLine::parse(line).expect("line parses into typed model");
        if let TraceLine::Step(step) = &parsed {
            if let Some(repeat) = &step.repeat {
                assert_eq!((repeat.id.as_str(), repeat.max), ("l0001", 15));
                assert_eq!(repeat.expect["timeout_ms"], 0, "a condition never waits");
                passes.push(repeat.pass);
            }
        }
        let reserialized = serde_json::to_value(&parsed).expect("typed model serializes");
        assert_eq!(
            serde_json::from_value::<TraceLine>(reserialized).ok(),
            Some(parsed)
        );
    }
    assert_eq!(passes, [1, 2], "two recorded passes, then a plain step");
}

/// A trace authored on the user's own agent names it: the schema and the
/// typed model both take `claude-code` and `codex` as the backend.
#[test]
fn an_agent_authored_header_validates_and_parses() {
    let validator = validator();
    let header_line = FIXTURE.lines().next().expect("fixture has a header line");
    for backend in ["claude-code", "codex"] {
        let mut header: serde_json::Value =
            serde_json::from_str(header_line).expect("header is JSON");
        header["agent"] = serde_json::json!({"backend": backend, "model": "default"});
        assert!(
            validator.validate(&header).is_ok(),
            "{backend} header failed schema validation: {:?}",
            validator.iter_errors(&header).next()
        );
        let parsed = TraceLine::parse(&header.to_string()).expect("header parses");
        assert!(matches!(parsed, TraceLine::Header(_)));
    }
}
