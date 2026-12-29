//! Unit tests for `src/author/data_policy.rs`. Compiled as that file's `tests` module
//! (see the `#[path]` there), not as an integration test.

use super::*;

fn asks_first(variables: &[&str]) -> DataPolicy {
    DataPolicy {
        variables: variables.iter().map(|name| name.to_string()).collect(),
        invent: false,
    }
}

/// The model hears which values were supplied, by name, and how to type
/// one; whether it may make up the rest is the person's call (#943).
#[test]
fn the_data_rule_names_supplied_values_and_says_whether_to_invent() {
    let asking = data_rule(&asks_first(&["FIRST_NAME", "LAST_NAME"]));
    assert!(
        asking.contains(r#"by name: ["FIRST_NAME","LAST_NAME"]"#),
        "{asking}"
    );
    assert!(asking.contains("written ${NAME}"), "{asking}");
    assert!(asking.contains("Do NOT invent data"), "{asking}");
    assert!(
        asking.contains(r#"{"action":"data_not_supplied","fields":["#),
        "{asking}"
    );

    let allowed = data_rule(&DataPolicy {
        variables: vec!["FIRST_NAME".into()],
        invent: true,
    });
    assert!(allowed.contains(r#"by name: ["FIRST_NAME"]"#), "{allowed}");
    assert!(
        allowed.contains("may you invent plausible, valid data"),
        "{allowed}"
    );
    assert!(!allowed.contains("data_not_supplied"), "{allowed}");
    // The system prompt no longer tells the model to invent on its own.
    assert!(!SYSTEM_PROMPT.contains("Invent plausible"));
    assert!(SYSTEM_PROMPT.contains("follow the DATA RULE in the user message"));
}

#[test]
fn a_step_gives_a_value_it_words_whatever_the_case_and_spacing() {
    assert!(step_gives(
        "Type Ada  Lovelace into the name field",
        "ada lovelace"
    ));
    assert!(step_gives("Search for W-12345", "W-12345"));
    assert!(!step_gives("Fill in the registration form", "Amara"));
}

/// A value the step does not give is refused unless the person agreed
/// to made-up data; a supplied value's reference is always fine, and a
/// reference to a name nobody supplied is not.
#[test]
fn typed_text_is_refused_when_it_is_neither_given_nor_supplied() {
    let policy = asks_first(&["FIRST_NAME"]);
    let step = "Fill in the registration form";
    assert!(matches!(
        refused_text(&policy, step, "First name", "Amara"),
        Some(GroundingError::Invented { field }) if field == "First name"
    ));
    assert!(refused_text(&policy, step, "First name", "${FIRST_NAME}").is_none());
    assert!(refused_text(&policy, "Type Ada into the first name", "First name", "Ada").is_none());
    let unknown = refused_text(&policy, step, "Last name", "${LAST_NAME}");
    assert!(
        matches!(&unknown, Some(GroundingError::Rejected(reason))
                if reason.contains("LAST_NAME") && reason.contains(r#"["FIRST_NAME"]"#)),
        "{unknown:?}"
    );
    // A name the step itself uses needs no supplying here.
    assert!(refused_text(
        &policy,
        "Type ${USER} into the user field",
        "User",
        "${USER}"
    )
    .is_none());
    // The person agreed: the model may fill in what nothing supplies.
    let agreed = DataPolicy {
        variables: vec!["FIRST_NAME".into()],
        invent: true,
    };
    assert!(refused_text(&agreed, step, "First name", "Amara").is_none());
    // No policy set: authoring is as it was.
    assert!(refused_text(&DataPolicy::default(), step, "First name", "Amara").is_none());
    assert!(refused_text(&DataPolicy::default(), step, "First name", "${ANY}").is_none());
}

/// The refusal a person reads names the fields, says nothing was made
/// up, and carries the words the MCP server looks for.
#[test]
fn missing_data_reads_as_a_question_for_the_person() {
    let missing = DataNotSupplied::new(vec![
        "First name".into(),
        " Last name ".into(),
        "First name".into(),
        String::new(),
    ]);
    assert_eq!(missing.fields, ["First name", "Last name"]);
    let message = readable_reason(&missing.reason());
    assert!(
        message.contains("needs data that nothing supplies: First name, Last name"),
        "{message}"
    );
    assert!(message.contains(INVENT_CONSENT_MARKER), "{message}");
    assert!(message.contains("--invent-data"), "{message}");
    assert!(message.contains("${NAME}"), "{message}");
    // Any other reason is left as it is.
    assert_eq!(readable_reason("no element matches"), "no element matches");
    // The correction the model is sent names the reply that ends the step.
    let correction = GroundingError::Invented {
        field: "First name".into(),
    }
    .to_string();
    assert!(
        correction.contains(r#"{"action":"data_not_supplied","fields":["First name"]}"#),
        "{correction}"
    );
}
