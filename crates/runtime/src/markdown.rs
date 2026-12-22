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
