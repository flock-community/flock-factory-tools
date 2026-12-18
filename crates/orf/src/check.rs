//! Gate checks over a view: open blocking threads and tag thresholds (Open Factory Profile §2).

use std::fmt;

use serde_json::Value;

/// One tag that failed a [`tag_below`] check.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// Where the tag is, in event-target form: `diff` or `comment:<id>`.
    pub on: String,
    /// The tag id.
    pub id: String,
    /// Who applied it.
    pub by: String,
    /// Its value, not below the threshold.
    pub value: f64,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} by {} on {} is {}",
            self.id, self.by, self.on, self.value
        )
    }
}

/// Ids of thread roots with `blocking: true` whose status is open (absent counts as open).
pub fn no_open_blocking(view: &Value) -> Vec<String> {
    open_roots(view)
        .filter(|root| root["blocking"] == true)
        .filter_map(|root| root["id"].as_str().map(str::to_string))
        .collect()
}

/// Tags with exactly this `id` and a `value` not strictly below `value`, on the diff and on
/// open thread roots, from every `by`. Tags on replies, reviews and closed roots don't count.
pub fn tag_below(view: &Value, id: &str, value: f64) -> Vec<Failure> {
    let diff = tags(view).map(|tag| ("diff".to_string(), tag));
    let roots = open_roots(view).flat_map(|root| {
        let on = format!("comment:{}", root["id"].as_str().unwrap_or_default());
        tags(root).map(move |tag| (on.clone(), tag))
    });
    diff.chain(roots)
        .filter(|(_, tag)| tag["id"] == id)
        .filter_map(|(on, tag)| {
            let found = tag["value"].as_f64()?;
            (found >= value).then(|| Failure {
                on,
                id: id.to_string(),
                by: tag["by"].as_str().unwrap_or_default().to_string(),
                value: found,
            })
        })
        .collect()
}

fn open_roots(view: &Value) -> impl Iterator<Item = &Value> {
    items(&view["comments"]).filter(|comment| {
        comment["reply_to"].is_null() && matches!(comment["status"].as_str(), None | Some("open"))
    })
}

fn tags(item: &Value) -> impl Iterator<Item = &Value> {
    items(&item["tags"])
}

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}
