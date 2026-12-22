//! The size of a ticket (Open Factory Profile §16): its examples are counted, since no worker can
//! tell how long work takes. One count for the check of a stage and for `run start`.

use profile::Tickets;
use pulldown_cmark::{Event, HeadingLevel, Tag, TagEnd};

use crate::documents::parser;

/// What is wrong with the size of the ticket `text` and what to do, on one line; `None` when it
/// fits.
pub(crate) fn unfit(text: &str, tickets: &Tickets) -> Option<String> {
    let max = tickets.max_examples;
    match examples(text) {
        0 => Some(format!(
            "0 examples, at least 1 and at most {max}: write each as an item of a list under \
             `**Examples**`"
        )),
        count if count > max => Some(format!("{count} examples, at most {max}: split it")),
        _ => None,
    }
}

/// The examples of the ticket `text`: the items of the lists under its headings and bold
/// paragraphs `Examples`, a nested item with the one it is in.
fn examples(text: &str) -> u64 {
    // The level of the heading `Examples` we are under, and whether a bold paragraph is open.
    let mut heading: Option<HeadingLevel> = None;
    let mut paragraph = false;
    let mut nesting = 0;
    let mut count = 0;
    let mut events = parser(text);
    while let Some(event) = events.next() {
        match event {
            Event::Start(Tag::Item) => {
                if nesting == 0 && (paragraph || heading.is_some()) {
                    count += 1;
                }
                nesting += 1;
            }
            Event::End(TagEnd::Item) => nesting -= 1,
            // An example's own text may be in bold, or hold a heading: it ends nothing.
            _ if nesting > 0 => {}
            Event::Start(Tag::Heading { level, .. }) => {
                let (_, named) = title(&mut events, TagEnd::Heading(level));
                paragraph = false;
                if heading.is_none_or(|open| level <= open) {
                    heading = named.then_some(level);
                }
            }
            Event::Start(Tag::Paragraph) => {
                let (bold, named) = title(&mut events, TagEnd::Paragraph);
                if bold {
                    paragraph = named;
                }
            }
            _ => {}
        }
    }
    count
}

/// Reads up to `end`: whether the text starts in bold, and whether it is only `Examples`.
fn title<'a>(events: &mut impl Iterator<Item = Event<'a>>, end: TagEnd) -> (bool, bool) {
    let mut events = events
        .take_while(|event| *event != Event::End(end))
        .peekable();
    let bold = matches!(events.peek(), Some(Event::Start(Tag::Strong)));
    let text: String = events
        .filter_map(|event| match event {
            Event::Text(part) | Event::Code(part) => Some(part.to_string()),
            Event::SoftBreak | Event::HardBreak => Some(" ".into()),
            _ => None,
        })
        .collect();
    let name = text.trim().trim_end_matches(':').trim_end();
    (bold, name.eq_ignore_ascii_case("examples"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICKET: &str = "# SR-7. The log survives

**Goal:** no event is lost.

- Not an example.

**Examples**
- **Half a line.** Given a log, When it is read:
  - event 1 is there;
  - nothing else is:
    1. no half line
    2. no error
- **A cancelled append.** Given 300 appends.

  **When** one is cancelled, the next has its number.
- Plain.

**Non-goals:**
- Repairing.
- More servers.

## Module
- `server`
";

    #[test]
    fn the_top_level_items_under_examples_are_counted() {
        for (name, text, expected) in [
            ("a bold paragraph, up to the next one", TICKET, 3),
            (
                "up to a heading",
                "**Examples**\n\n1. a\n2. b\n\n### More\n\n- c\n",
                2,
            ),
            (
                "a heading, up to one of its level",
                "## Examples\n\n- a\n\n### Errors\n\n**Always**\n\n- b\n\n## Non-goals\n\n- c\n",
                2,
            ),
            (
                "a heading, up to a higher one",
                "### Examples:\n- a\n\n# Next\n- b\n",
                1,
            ),
            ("a colon in the bold", "**Examples:**\n- a\n- b\n", 2),
            ("a colon after it", "**Examples**:\n- a\n- b\n", 2),
            ("lower case", "**examples**\n- a\n\n## EXAMPLES\n- b\n", 2),
            (
                "blank lines between the items",
                "**Examples**\n\n- **a.** One.\n\n- **b.** Two.\n\n  **c.** Still two.\n\n- d\n",
                3,
            ),
            (
                "a code block",
                "**Examples**\n\n```\n- no\n## Examples\n```\n\n- a\n\n  ```\n  - no\n  ```\n\n      - no\n",
                1,
            ),
            (
                "two lists, with a paragraph between",
                "**Examples**\n\n- a\n- b\n\nAnd when **it** fails:\n\n1. c\n",
                3,
            ),
            (
                "bold examples under their own heading, once",
                "## Examples\n\n**Examples**\n\n- a\n",
                1,
            ),
            ("Windows line ends", "**Examples**\r\n- a\r\n- b\r\n", 2),
            ("no section", "# Prices\n\n- a\n- b\n", 0),
            ("a section without a list", "**Examples**\n\nGiven a.\n", 0),
            (
                "a section of another name",
                "## Counter-examples\n\n- a\n",
                0,
            ),
            (
                "the word with more behind it",
                "**Examples** of the old kind\n\n- a\n",
                0,
            ),
            ("the word without bold", "Examples:\n\n- a\n", 0),
            ("nothing", "", 0),
        ] {
            assert_eq!(examples(text), expected, "{name}");
        }
    }

    #[test]
    fn a_ticket_fits_from_one_example_to_the_most_allowed() {
        let tickets = Tickets {
            files: "docs/tickets/*.md".into(),
            max_examples: 2,
        };
        let ticket = |count: usize| format!("**Examples**\n{}", "- a\n".repeat(count));
        assert_eq!(unfit(&ticket(1), &tickets), None);
        assert_eq!(unfit(&ticket(2), &tickets), None);
        assert_eq!(
            unfit(&ticket(3), &tickets).as_deref(),
            Some("3 examples, at most 2: split it")
        );
        assert_eq!(
            unfit("# Prices\n", &tickets).as_deref(),
            Some(
                "0 examples, at least 1 and at most 2: write each as an item of a list under `**Examples**`"
            )
        );
    }
}
