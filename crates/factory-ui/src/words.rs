//! What a spec says in code, in plain words; and texts from runs made fit to show.

use profile::{Check, Stage, When};
use runtime::Item;

/// What a check asks for, as something that must hold.
pub(crate) fn check(check: &Check) -> String {
    match check {
        Check::Run { command, .. } => format!("`{}` succeeds", first_line(command)),
        Check::NoOpenBlocking => "No blocking finding is open".to_string(),
        Check::NoOwnOpenBlocking => "None of its own blocking findings is open".to_string(),
        Check::TagBelow { id, value } => format!("The grade `{id}` is below {value}"),
        Check::HasTag { id } => format!("The change has a grade `{id}`"),
        Check::EveryHunk { id } => format!("Every part of the change has a grade `{id}`"),
        Check::TicketsSized => "Every written ticket has examples, and not too many".to_string(),
    }
}

/// A check as the events name it, for one the spec no longer explains.
pub(crate) fn recorded(name: &str) -> String {
    match name.strip_prefix("run: ") {
        Some(command) => format!("`{}` succeeds", first_line(command)),
        None => name.to_string(),
    }
}

/// When an edge is taken.
pub(crate) fn when(text: &str, condition: Option<&When>) -> String {
    if !text.trim().is_empty() {
        return text.trim().to_string();
    }
    match condition {
        Some(When::Check(holds)) => check(holds),
        Some(When::Gate { gate, answer }) => format!("You answered `{answer}` at {gate}"),
        Some(When::Ticket(true)) => "The run has a ticket".to_string(),
        Some(When::Ticket(false)) => "The run has no ticket".to_string(),
        None => String::new(),
    }
}

/// What the runtime does around a stage's worker, a sentence each.
pub(crate) fn around(stage: &Stage) -> Vec<String> {
    let mut said = Vec::new();
    if !stage.join.is_empty() {
        said.push(format!(
            "Starts when {} have ended.",
            stage.join.join(" and ")
        ));
    }
    if stage.classify {
        said.push("Is skipped when no finding was fixed.".to_string());
    }
    if stage.questions {
        said.push("May ask you questions.".to_string());
    }
    if stage.review {
        said.push("Leaves its findings in the review.".to_string());
    }
    said.push(match stage.max_rounds {
        1 => "Has one round; then it asks you.".to_string(),
        n => format!("Has at most {n} rounds; then it asks you."),
    });
    said
}

/// How a person answers an item, as `factory` takes it.
pub(crate) fn how_to_answer(item: &Item) -> String {
    let answer = match item.answers.is_empty() {
        true => "\"<your answer>\"".to_string(),
        false => format!("<{}>", item.answers.join("|")),
    };
    format!("factory run answer {} {answer}", item.id)
}

pub(crate) fn first_line(text: &str) -> &str {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim()
}

/// A ticket's or run's first line, without Markdown's `#` and without its own key.
pub(crate) fn title(input: &str, key: Option<&str>) -> String {
    let line = first_line(input).trim_start_matches('#').trim();
    let rest = key.and_then(|key| line.strip_prefix(key));
    let rest = rest.and_then(|rest| rest.strip_prefix(['.', ':']));
    clean(rest.map_or(line, str::trim), 300)
}

/// A text a model or a program wrote: at most its last `most` characters, without what looks like
/// a secret.
pub(crate) fn tail(text: &str, most: usize) -> String {
    let long = text.chars().count().saturating_sub(most);
    let cut: String = text.chars().skip(long).collect();
    let cut = hidden(&cut);
    if long > 0 { format!("…{cut}") } else { cut }
}

/// The same, at most its first characters.
pub(crate) fn clean(text: &str, most: usize) -> String {
    let long = text.chars().count() > most;
    let mut cut = hidden(&text.chars().take(most).collect::<String>());
    if long {
        cut.push('…');
    }
    cut
}

/// With a capital, as a line of its own.
pub(crate) fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).collect()
}

const HIDDEN: &str = "[hidden]";
/// How the tokens begin that a build or an agent is likely to have.
const TOKENS: [&str; 13] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "sk-",
    "npm_",
    "xoxb-",
    "xoxp-",
    "AKIA",
    "eyJ",
];
const SECRET_NAMES: [&str; 6] = [
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "API_KEY",
    "PRIVATE_KEY",
];

/// Leaves out what looks like a secret: a well-known token, and the value of a variable whose name
/// says it is one. A last resort: a text can hold one that looks like nothing.
fn hidden(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .scan(false, |bearer, piece| {
            let word = piece.trim_end();
            let key = word.ends_with("\":") && names_secret(word);
            let next = key || word.eq_ignore_ascii_case("bearer");
            let after = std::mem::replace(bearer, next);
            let kept = match secret_from(word) {
                _ if after && word.len() >= 16 => Some(0),
                found => found,
            };
            Some(match kept {
                Some(at) => format!("{}{HIDDEN}{}", &word[..at], &piece[word.len()..]),
                None => piece.to_string(),
            })
        })
        .collect()
}

fn names_secret(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    SECRET_NAMES.iter().any(|secret| name.contains(secret))
}

/// Where the secret in `word` begins.
fn secret_from(word: &str) -> Option<usize> {
    let inside = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let named = word.match_indices(['=', ':']).map(|(at, _)| at).find(|at| {
        let before = &word[..*at];
        let name = before.trim_end_matches(inside).len();
        names_secret(&before[name..]) && word.len() > at + 1
    });
    if let Some(at) = named {
        return Some(at + 1);
    }
    TOKENS
        .iter()
        .filter_map(|token| {
            let at = word.find(token)?;
            let starts = !word[..at].ends_with(inside);
            let long = word[at..].chars().take_while(|c| inside(*c)).count() >= 20;
            (starts && long).then_some(at)
        })
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_has_no_marks_and_no_key() {
        let text = "\n# SR-7. A price per store\n\nmore";
        assert_eq!(title(text, Some("SR-7")), "A price per store");
        assert_eq!(title(text, None), "SR-7. A price per store");
        assert_eq!(title("SR-70 is next", Some("SR-7")), "SR-70 is next");
    }

    #[test]
    fn secrets_are_left_out_and_the_rest_stays_as_it_is() {
        let token = format!("ghp_{}", "a1".repeat(18));
        let text = format!(
            "push with {token}\n  GITHUB_TOKEN=abc next\nAuthorization: Bearer abcdefghijklmnopq.rs\tend"
        );
        assert_eq!(
            clean(&text, 1_000),
            "push with [hidden]\n  GITHUB_TOKEN=[hidden] next\nAuthorization: Bearer [hidden]\tend"
        );
        let json = "{ \"api_token\": \"abcdefghijklmnop\" } https://x.nl/?token=abc";
        assert_eq!(
            clean(json, 1_000),
            "{ \"api_token\": [hidden] } https://x.nl/?token=[hidden]"
        );
        let plain = "task-list sk-1  the token is: short\n\n  tokens\u{e9} = 3 ";
        assert_eq!(clean(plain, 1_000), plain);
    }

    #[test]
    fn a_long_text_is_cut_by_characters() {
        assert_eq!(clean("ééé", 2), "éé…");
        assert_eq!(tail("ééa", 2), "…éa");
        assert_eq!(tail("éa", 2), "éa");
    }
}
