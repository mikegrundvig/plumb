//! What an agent needs to be told, from the README's own text: the order
//! of work (the README's workflow, which is also what the MCP server says
//! of itself when an agent connects), and the reference by topic (each
//! README section). One owner for each fact: nothing here is written
//! twice. `plumb guide [topic]`, MCP `guide`.

const README: &str = include_str!("../README.md");

/// The order of work: the README between its workflow marks.
pub fn workflow() -> String {
    let (open, close) = ("<!-- workflow -->", "<!-- /workflow -->");
    let from = README.find(open).map(|i| i + open.len()).unwrap_or(0);
    let to = README.find(close).unwrap_or(from);
    README[from..to].trim().to_string()
}

/// A heading as a topic's key: "The circuit review" is `the-circuit-review`.
fn key(heading: &str) -> String {
    let words: Vec<String> = heading.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    words.join("-")
}

/// The README's sections: key, heading, text (to the next heading).
fn sections() -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = Vec::new();
    let mut fenced = false;
    for line in README.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
        }
        let heading = (!fenced).then(|| line.strip_prefix("### ").or(line.strip_prefix("## "))).flatten();
        match (heading, out.last_mut()) {
            (Some(h), _) => out.push((key(h), h.to_string(), String::new())),
            (None, Some(last)) => {
                // (the workflow's marks are for this file, not for a reader)
                if !line.starts_with("<!--") {
                    last.2.push_str(line);
                    last.2.push('\n');
                }
            }
            (None, None) => {}
        }
    }
    out.retain(|s| !s.2.trim().is_empty());
    out
}

/// The guide: with no topic, the order of work and the topics there are;
/// with one (its key, or words of its heading), that section.
pub fn answer(topic: Option<&str>) -> Result<String, String> {
    let all = sections();
    let list = || all.iter().map(|s| format!("  {:28} {}", s.0, s.1)).collect::<Vec<_>>().join("\n");
    let Some(asked) = topic.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(format!("{}\n\nTopics (`guide <topic>` gives each):\n{}", workflow(), list()));
    };
    let words: Vec<String> = asked.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let exact: Vec<&(String, String, String)> = all.iter().filter(|s| s.0 == words.join("-")).collect();
    let close: Vec<&(String, String, String)> = all.iter().filter(|s| words.iter().all(|w| s.0.split('-').any(|k| k == w))).collect();
    match (exact.first(), close.as_slice()) {
        (Some(s), _) | (None, [s]) => Ok(format!("{}\n\n{}", s.1, s.2.trim())),
        (None, []) => Err(format!("no topic {asked}. The topics:\n{}", list())),
        (None, several) => Err(format!("{asked} could be {}", several.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(" or "))),
    }
}

/// `plumb guide [topic]`. Exit 0, or 1 for a topic there is not.
pub fn run(args: &[String]) -> i32 {
    let words: Vec<&str> = args.iter().filter(|a| !a.starts_with("--")).map(String::as_str).collect();
    match answer(if words.is_empty() { None } else { Some(words.join(" ")) }.as_deref()) {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(e) => {
            println!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_of_work_names_every_tool() {
        let w = workflow();
        // what an agent is told when it connects: short (clients cut long instructions), and every tool in it
        assert!(w.len() > 400 && w.len() < 2000, "{} characters", w.len());
        for tool in ["guide", "lookup_part", "review_circuit", "check_placement", "place_board", "route_board", "job_status", "probe_copper", "fab_files"] {
            assert!(w.contains(&format!("`{tool}`")), "the workflow does not name {tool}");
        }
        for must in ["libsource", "pinfunction", "intent"] {
            assert!(w.contains(must), "the workflow does not say {must}");
        }
        assert!(!w.contains("<!--"));
    }

    #[test]
    fn the_reference_by_topic() {
        // rows: what is asked, and a phrase its answer holds (or, for what is not a topic, the error's)
        for (asked, ok, holds) in [
            (None, true, "the-circuit-review"),
            (None, true, "`review_circuit`"),
            (Some("the-circuit-review"), true, "input_floating"),
            (Some("circuit review"), true, "[[accept]]"),
            (Some("library"), true, "plumb lookup symbol"),
            (Some("placing"), true, "[[fixed]]"),
            (Some("agent"), true, "claude mcp add"),
            (Some("the"), false, "could be"),
            (Some("antenna tuning"), false, "The topics:"),
        ] {
            let got = answer(asked);
            assert_eq!(got.is_ok(), ok, "{asked:?}: {got:?}");
            let text = got.unwrap_or_else(|e| e);
            assert!(text.contains(holds), "{asked:?}: wanted {holds:?} in:\n{}", &text[..text.len().min(400)]);
        }
        // a heading inside a code block is not a topic
        assert!(sections().iter().all(|s| !s.1.contains('`') || !s.1.starts_with('#')));
    }
}
