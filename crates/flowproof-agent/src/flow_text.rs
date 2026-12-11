//! Replace one step in a flow file's text and leave every other byte as its
//! author wrote it. Writing the flow back from parsed YAML drops every
//! comment and restyles the whole file (#939).
//!
//! It reads just enough YAML layout to find a block-style `steps:` list and
//! declines anything else (a flow-style `[a, b]` list, a tab indent). Its
//! result is used only when it parses to exactly the document the caller
//! expects, so a mistake here costs formatting, never correctness.

use std::ops::Range;

use serde_yaml::Value;

/// One line of the file: its text, and the line ending that followed it.
struct Line<'a> {
    text: &'a str,
    end: &'a str,
}

impl Line<'_> {
    /// Leading spaces, or `None` for a line that says nothing about layout:
    /// blank, or a comment.
    fn indent(&self) -> Option<usize> {
        let content = self.text.trim_start_matches(' ');
        (!content.is_empty() && !content.starts_with('#')).then(|| self.text.len() - content.len())
    }
}

fn lines(flow: &str) -> Vec<Line<'_>> {
    flow.split_inclusive('\n')
        .map(|raw| {
            let text = raw.strip_suffix('\n').unwrap_or(raw);
            let text = text.strip_suffix('\r').unwrap_or(text);
            Line {
                text,
                end: &raw[text.len()..],
            }
        })
        .collect()
}

/// The text after a list item's `- `, when the line starts an item.
fn after_dash(content: &str) -> Option<&str> {
    let rest = content.strip_prefix('-')?;
    (rest.is_empty() || rest.starts_with(' ')).then(|| rest.trim_start_matches(' '))
}

/// Whether `content` is a `steps:` key with its list on the lines below.
fn is_steps_key(content: &str) -> bool {
    content
        .strip_prefix("steps:")
        .is_some_and(|rest| rest.trim().is_empty() || rest.trim_start().starts_with('#'))
}

/// The items of the block list that starts below the key on line `key`, as
/// line ranges, with the list's indentation. `key_indent` is the column the
/// key itself sits at; the list may not be indented less.
fn list_items(
    lines: &[Line],
    key: usize,
    key_indent: usize,
    end: usize,
) -> Option<(usize, Vec<Range<usize>>)> {
    let first = (key + 1..end).find(|&i| lines[i].indent().is_some())?;
    let indent = lines[first].indent()?;
    if indent < key_indent || after_dash(&lines[first].text[indent..]).is_none() {
        return None;
    }
    let mut starts = vec![first];
    let mut list_end = end;
    for (i, line) in lines.iter().enumerate().take(end).skip(first + 1) {
        match line.indent() {
            Some(n) if n < indent => {
                list_end = i;
                break;
            }
            Some(n) if n == indent => {
                if after_dash(&line.text[indent..]).is_none() {
                    list_end = i;
                    break;
                }
                starts.push(i);
            }
            _ => {}
        }
    }
    let items = starts
        .iter()
        .enumerate()
        .map(|(n, &start)| {
            let mut stop = starts.get(n + 1).copied().unwrap_or(list_end);
            // Blank lines and comments below an item belong to what follows
            // it, usually as the next step's heading. A deeper comment may
            // be part of a block scalar, so it stays with the item.
            while stop > start + 1
                && (lines[stop - 1].text.trim().is_empty()
                    || lines[stop - 1]
                        .text
                        .trim_start_matches(' ')
                        .starts_with('#')
                        && lines[stop - 1].text.len() - lines[stop - 1].text.trim_start().len()
                            <= indent)
            {
                stop -= 1;
            }
            start..stop
        })
        .collect();
    Some((indent, items))
}

/// The `steps:` key of the block step on `item`: the shallowest one, which
/// is the step's own before any nested deeper (`repeat:` holds its steps
/// one level down).
fn nested_key(lines: &[Line], item: &Range<usize>, indent: usize) -> Option<(usize, usize)> {
    item.clone()
        .filter_map(|i| {
            let text = lines[i].text;
            let (column, content) = if i == item.start {
                let content = after_dash(&text[indent..])?;
                (text.len() - content.len(), content)
            } else {
                let column = lines[i].indent()?;
                (column, &text[column..])
            };
            is_steps_key(content).then_some((column, i))
        })
        .min()
        .map(|(column, i)| (i, column))
}

/// A trailing ` # comment` on a one-line step, found without guessing at
/// YAML quoting: the cut is a comment exactly when the text before it means
/// the same as the whole.
fn trailing_comment(content: &str) -> &str {
    let Ok(whole) = serde_yaml::from_str::<Value>(content) else {
        return "";
    };
    content
        .match_indices('#')
        .filter(|(at, _)| content[..*at].ends_with([' ', '\t']))
        .map(|(at, _)| content[..at].trim_end().len())
        .find(|&cut| serde_yaml::from_str::<Value>(&content[..cut]).is_ok_and(|v| v == whole))
        .map_or("", |cut| &content[cut..])
}

/// `flow` with the step at `path` replaced by `step`, every other byte
/// unchanged; `None` when the step's lines can't be found for certain.
///
/// `expected` is the parsed flow with the step already replaced. The result
/// is returned only if it parses to exactly that.
pub(crate) fn replace_step(
    flow: &str,
    path: &[usize],
    step: &Value,
    expected: &Value,
) -> Option<String> {
    let lines = lines(flow);
    let (&last, outer) = path.split_last()?;
    let key = lines
        .iter()
        .position(|l| l.indent() == Some(0) && is_steps_key(l.text))?;
    let (mut indent, mut items) = list_items(&lines, key, 0, lines.len())?;
    for &i in outer {
        let item = items.get(i)?.clone();
        let (key, column) = nested_key(&lines, &item, indent)?;
        (indent, items) = list_items(&lines, key, column, item.end)?;
    }
    let span = items.get(last)?.clone();

    let rendered = serde_yaml::to_string(step).ok()?;
    let new: Vec<&str> = rendered.lines().collect();
    let first = &lines[span.start];
    // A note the author put at the end of a one-line step stays there.
    let note = if span.len() == 1 && new.len() == 1 {
        after_dash(&first.text[indent..]).map_or("", trailing_comment)
    } else {
        ""
    };
    let ending = if first.end.is_empty() {
        "\n"
    } else {
        first.end
    };
    let pad = " ".repeat(indent);
    let mut out = String::with_capacity(flow.len() + rendered.len());
    for line in &lines[..span.start] {
        out.push_str(line.text);
        out.push_str(line.end);
    }
    for (n, text) in new.iter().enumerate() {
        match (n, text.is_empty()) {
            (0, _) => out.push_str(&format!("{pad}- {text}{note}")),
            (_, true) => {}
            (_, false) => out.push_str(&format!("{pad}  {text}")),
        }
        // The file's last line may have had no line ending; keep it so.
        let last_of_file = n + 1 == new.len() && span.end == lines.len();
        out.push_str(if last_of_file {
            lines[span.end - 1].end
        } else {
            ending
        });
    }
    for line in &lines[span.end..] {
        out.push_str(line.text);
        out.push_str(line.end);
    }
    serde_yaml::from_str::<Value>(&out)
        .is_ok_and(|parsed| parsed == *expected)
        .then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Replace the step at `path` with `step_yaml`, the way a repair does.
    fn replaced(flow: &str, path: &[usize], step_yaml: &str) -> Option<String> {
        let step: Value = serde_yaml::from_str(step_yaml).expect("step parses");
        let mut expected: Value = serde_yaml::from_str(flow).expect("flow parses");
        let mut list = &mut expected["steps"];
        for &i in &path[..path.len() - 1] {
            let block = &mut list[i];
            list = if block.get("steps").is_some() {
                &mut block["steps"]
            } else {
                &mut block["repeat"]["steps"]
            };
        }
        list[path[path.len() - 1]] = step.clone();
        replace_step(flow, path, &step, &expected)
    }

    const FLOW: &str = "\
name: Insurance
app: web
browser:
  clock:
    at: \"2026-08-04T12:00:00Z\"
url: https://example.test/
steps:
  # Open the Truck application.
  - rules: Click the 1st \"id:nav_truck\"

  # Enter Vehicle Data.
  - rules: Select BMW from the \"id:makee\" field   # the dropdown
  - Type 150 into the engine field
";

    /// Issue #939: a one-step repair deleted every comment in the file and
    /// re-indented every step. Only the step's own line may change.
    #[test]
    fn only_the_steps_own_line_changes() {
        let patched =
            replaced(FLOW, &[1], "rules: Select BMW from the \"id:make\" field").expect("found");
        assert_eq!(patched, FLOW.replace("id:makee", "id:make"));
        // The last step, in a file with no final newline.
        let bare = FLOW.trim_end();
        let patched = replaced(bare, &[2], "Type 160 into the engine field").expect("found");
        assert_eq!(patched, bare.replace("150", "160"));
    }

    #[test]
    fn steps_flush_with_the_key_and_windows_line_endings() {
        let flow = "name: x\r\napp: web\r\nsteps:\r\n# first\r\n- Click \"Old\"\r\n- Click \"Keep\"\r\nmock: {}\r\n";
        let patched = replaced(flow, &[0], "Click \"New\"").expect("found");
        assert_eq!(patched, flow.replace("Old", "New"));
    }

    const NESTED: &str = "\
name: demo
app: web
steps:
  - Open the orders page
  - when: page shows Cookie banner
    steps:
      # the banner only shows on a first visit
      - Click \"Accept\"
  - repeat:
      until: page shows No orders
      steps:
        - Click \"Delete\"
        - Wait until page shows Deleted within 5s
  - Click \"Done\"
";

    #[test]
    fn a_step_inside_a_block_is_found_through_its_own_steps_key() {
        let patched = replaced(NESTED, &[1, 0], "Click \"Accept all\"").expect("found");
        assert_eq!(patched, NESTED.replace("\"Accept\"", "\"Accept all\""));
        let patched =
            replaced(NESTED, &[2, 1], "Wait until page shows Deleted within 30s").expect("found");
        assert_eq!(patched, NESTED.replace("within 5s", "within 30s"));
    }

    /// A step may take several lines before or after.
    #[test]
    fn a_step_can_shrink_or_grow_across_lines() {
        let flow = "name: x\napp: web\nsteps:\n  - assert: page shows Total\n    within: 5s\n  # next\n  - Click \"Go\"\n";
        let patched = replaced(flow, &[0], "Click \"Total\"").expect("found");
        assert_eq!(
            patched,
            "name: x\napp: web\nsteps:\n  - Click \"Total\"\n  # next\n  - Click \"Go\"\n"
        );
        let patched = replaced(flow, &[1], "assert: page shows Done\nwithin: 9s").expect("found");
        assert_eq!(
            patched,
            flow.replace(
                "  - Click \"Go\"\n",
                "  - assert: page shows Done\n    within: 9s\n"
            )
        );
    }

    /// What it can't read for certain it declines, and the caller writes the
    /// parsed document instead.
    #[test]
    fn a_layout_it_does_not_recognise_is_declined() {
        let inline = "name: x\napp: web\nsteps: [Click \"Old\", Click \"Keep\"]\n";
        assert_eq!(replaced(inline, &[0], "Click \"New\""), None);
        let unchanged: Value = serde_yaml::from_str(FLOW).expect("flow parses");
        let step = Value::String("Click \"New\"".into());
        assert_eq!(replace_step(FLOW, &[9], &step, &unchanged), None);
    }
}
