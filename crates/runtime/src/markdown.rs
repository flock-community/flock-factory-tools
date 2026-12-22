//! Markdown the runtime embeds in text of its own: a worker's input and a run's result.

/// Moves the Markdown headings of embedded text down so its highest is at `top`: a summary, a
/// ticket or a note is written as a document of its own, and its `#` would otherwise outrank
/// the sections it is put in. Text whose headings are all deeper already stays as it is. Lines in fenced code blocks
/// are not headings.
pub(crate) fn demote(text: &str, top: usize) -> String {
    let mut fence: Option<&str> = None;
    let mut levels = Vec::new();
    for line in text.lines() {
        match heading_level(line, &mut fence) {
            Some(level) => levels.push(level),
            None => continue,
        }
    }
    let Some(highest) = levels.into_iter().min() else {
        return text.to_string();
    };
    let shift = top.saturating_sub(highest);
    if shift == 0 {
        return text.to_string();
    }
    let mut fence = None;
    let lines: Vec<String> = text
        .lines()
        .map(|line| match heading_level(line, &mut fence) {
            Some(level) => {
                let indent = line.len() - line.trim_start().len();
                let rest = &line.trim_start()[level..];
                format!(
                    "{}{}{rest}",
                    &line[..indent],
                    "#".repeat((level + shift).min(6))
                )
            }
            None => line.to_string(),
        })
        .collect();
    lines.join("\n")
}

/// The level of an ATX heading (CommonMark: up to three spaces, one to six `#`, then a space
/// or the line's end), keeping track of the fenced code block `fence` is in.
fn heading_level<'a>(line: &'a str, fence: &mut Option<&'a str>) -> Option<usize> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let trimmed = line.trim_start_matches(' ');
    if indent <= 3 {
        for marker in ["```", "~~~"] {
            if trimmed.starts_with(marker) {
                match fence {
                    Some(open) if trimmed.starts_with(*open) => *fence = None,
                    Some(_) => {}
                    None => *fence = Some(marker),
                }
                return None;
            }
        }
    }
    if fence.is_some() || indent > 3 {
        return None;
    }
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    let after = trimmed[level..].chars().next();
    ((1..=6).contains(&level) && matches!(after, None | Some(' ' | '\t'))).then_some(level)
}

/// A run of backticks longer than any in `text`, and at least `least`: what encloses it as
/// code whatever it holds.
pub(crate) fn fence(text: &str, least: usize) -> String {
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    "`".repeat(least.max(longest + 1))
}

/// A worker's text without what would reach past itself in the pull request: an `@name`
/// notifies nobody and no HTML tag or comment opens, by a character of no width after the `@`,
/// the `<` and the `&` of a character's number. Also in code, where it can't be seen either:
/// telling for certain what GitHub takes for code is what would go wrong.
pub fn harmless(text: &str) -> String {
    const NO_WIDTH: char = '\u{200b}';
    let mut out = String::with_capacity(text.len());
    let mut before: Option<char> = None;
    for (at, c) in text.char_indices() {
        out.push(c);
        let rest = &text[at + c.len_utf8()..];
        let next = rest.chars().next();
        let opens = match c {
            '@' => {
                next.is_some_and(|n| n.is_ascii_alphanumeric())
                    && !before.is_some_and(|b| b.is_ascii_alphanumeric())
            }
            '<' => {
                next.is_some_and(|n| n.is_ascii_alphabetic() || "/!?".contains(n))
                    && !rest.starts_with("https://")
                    && !rest.starts_with("http://")
            }
            '&' => rest.starts_with('#') || rest.starts_with("commat"),
            _ => false,
        };
        if opens {
            out.push(NO_WIDTH);
        }
        before = Some(c);
    }
    out
}

/// `text` as a code span of one line, whatever it holds: white space as single spaces, cut at
/// `most` characters, and without the characters that turn the direction of what follows.
pub fn code(text: &str, most: usize) -> String {
    let turns = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let text: String = text
        .chars()
        .filter(|c| !turns(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cut: String = line.chars().take(most).collect();
    if cut.len() < line.len() {
        cut.push('…');
    }
    if cut.is_empty() {
        cut.push('?');
    }
    let fence = fence(&cut, 1);
    // CommonMark takes one space off both ends again.
    let space = if cut.starts_with('`') || cut.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{space}{cut}{space}{fence}")
}

/// `text` with the fenced code block closed that it leaves open: what the runtime writes after
/// it would be code too. One in a list item or a quote ends with that.
pub(crate) fn closed(text: &str) -> String {
    match open_fence(text) {
        Some((marker, length)) => {
            format!("{}\n{}", text.trim_end(), marker.to_string().repeat(length))
        }
        None => text.to_string(),
    }
}

/// The fenced code block that is open at the text's end and in no list item, as CommonMark
/// reads it.
fn open_fence(text: &str) -> Option<(char, usize)> {
    /// The marker, its length, and where its list item's text starts: 0 outside any.
    struct Open(char, usize, usize);
    let mut open: Option<Open> = None;
    // Where the text of each list item starts that a line may still belong to.
    let mut items: Vec<usize> = Vec::new();
    let mut paragraph = false;
    for line in text.lines() {
        let line = line.replace('\t', "    ");
        let content = line.trim_start_matches(' ');
        let indent = line.len() - content.len();
        if content.is_empty() {
            paragraph = false;
            continue;
        }
        if let Some(Open(marker, length, item)) = &open {
            if indent >= *item {
                let run = content.chars().take_while(|c| c == marker).count();
                let closes = run >= *length && content[run..].trim().is_empty();
                if closes && indent - item <= 3 {
                    open = None;
                }
                continue;
            }
            // Its list item is over, and it with it.
            open = None;
        }
        let (mut at, mut rest) = (indent, content);
        let item_of =
            |items: &[usize], at: usize| items.iter().rev().find(|item| at >= **item).copied();
        let starts_block =
            fence_of(rest).is_some() || rest.starts_with(['#', '>']) || item_text(rest).is_some();
        if !paragraph || starts_block {
            items.retain(|item| at >= *item);
        }
        // `- 1. ```: one line may open several items, and a fence in the last.
        while at - item_of(&items, at).unwrap_or(0) <= 3
            && let Some(width) = item_text(rest)
        {
            at += width;
            rest = rest[width..].trim_start_matches(' ');
            items.push(at);
        }
        let item = item_of(&items, at).unwrap_or(0);
        if at - item <= 3
            && let Some((marker, length)) = fence_of(rest)
        {
            open = Some(Open(marker, length, item));
            paragraph = false;
        } else {
            paragraph = !rest.is_empty() && !rest.starts_with('#');
        }
    }
    open.filter(|Open(_, _, item)| *item == 0)
        .map(|Open(marker, length, _)| (marker, length))
}

/// The marker and its length when a line opens a fenced code block.
fn fence_of(line: &str) -> Option<(char, usize)> {
    let marker = line.chars().next().filter(|c| ['`', '~'].contains(c))?;
    let length = line.chars().take_while(|c| *c == marker).count();
    let info = &line[length..];
    (length >= 3 && (marker == '~' || !info.contains('`'))).then_some((marker, length))
}

/// How far the text of a list item starts after its marker, when a line opens one.
fn item_text(line: &str) -> Option<usize> {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let marker = match line[digits..].chars().next()? {
        '-' | '+' | '*' if digits == 0 => 1,
        '.' | ')' if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    let after = &line[marker..];
    let spaces = after.len() - after.trim_start_matches(' ').len();
    match spaces {
        0 if after.is_empty() => Some(marker + 1),
        0 => None,
        1..=4 => Some(marker + spaces),
        // More is an indented code block in the item.
        _ => Some(marker + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_not_called_and_no_tag_or_comment_opens() {
        for (text, expected) in [
            ("@ann, look", "@\u{200b}ann, look"),
            ("(@flock/team)", "(@\u{200b}flock/team)"),
            ("_@ann_", "_@\u{200b}ann_"),
            ("x/@ann é@ann", "x/@\u{200b}ann é@\u{200b}ann"),
            (
                "&#64;ann &commat;ann",
                "&\u{200b}#64;ann &\u{200b}commat;ann",
            ),
            ("<details><!-- a", "<\u{200b}details><\u{200b}!-- a"),
            ("List<String>", "List<\u{200b}String>"),
        ] {
            assert_eq!(harmless(text), expected);
        }
        for same in [
            "reviewer@1.0.0",
            "a@b.nl",
            "a < b && c <= d @ e",
            "<https://example.com/a>",
        ] {
            assert_eq!(harmless(same), same);
        }
    }

    #[test]
    fn a_code_span_holds_whatever_it_is_given_on_one_line() {
        for (text, expected) in [
            ("UseUnsigned", "`UseUnsigned`"),
            ("a`b", "``a`b``"),
            ("``x`", "``` ``x` ```"),
            ("a\n\n## b\u{2028}c", "`a ## b c`"),
            ("a\u{202e}b", "`ab`"),
            (" \n", "`?`"),
            ("abcdef", "`abcdef`"),
            ("abcdefg", "`abcdef…`"),
        ] {
            let most = if text.starts_with("abc") { 6 } else { 50 };
            assert_eq!(code(text, most), expected);
        }
    }

    #[test]
    fn only_a_block_that_would_go_on_is_closed() {
        for (text, end) in [
            ("a\n```kotlin\nval x = 1", "\n```"),
            ("~~~~\n```\n~~~\n", "\n~~~~"),
            ("  ```\ncode\n```\nafter\n````", "\n````"),
            ("- a\n\nb\n  ```\ncode", "\n```"),
            // `a` ends the item, so the next one is outside it.
            ("- ```\n  x\n```\ncode", "\n```"),
        ] {
            assert_eq!(closed(text), format!("{}{end}", text.trim_end()), "{text}");
        }
        for same in [
            "plain",
            "```\nx\n```",
            "```\nx\n   `````  \nafter",
            "``` a`b\nno fence: a backtick in its first line",
            "    ```\nindented code",
            // These end with their list item or quote.
            "- a\n  ```\n  code",
            "1. a\n\n   ```\n   code\n\n   more",
            "- a\nstill a\n  ```\n  code",
            "- 1. ```\n     code",
            "> ```\n> code",
            "- a\n  ```\n  code\nnot code",
        ] {
            assert_eq!(closed(same), same);
        }
    }
}
