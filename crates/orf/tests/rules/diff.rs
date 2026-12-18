//! Rule cases for anchors checked against a diff.

use orf::{Diagnostic, check_anchors, parse_unified_diff};
use serde_json::{Value, json};

// Lines 10..=12 on both sides of `src/a.kt`, nothing else.
const DIFF: &str = "\
diff --git a/src/a.kt b/src/a.kt
--- a/src/a.kt
+++ b/src/a.kt
@@ -10,3 +10,3 @@
 ten
-eleven
+eleven!
 twelve
";

fn check(root: Value) -> Vec<Diagnostic> {
    let view = json!({
        "format": "open-review-format",
        "version": "0.1",
        "diff": { "base": "b", "head": "h" },
        "comments": [root],
    });
    check_anchors(&view, &parse_unified_diff(DIFF).expect("diff parses"))
}

fn root() -> serde_json::Map<String, Value> {
    json!({ "id": "c1", "author": { "type": "human", "name": "ann" }, "body": "x" })
        .as_object()
        .cloned()
        .expect("object")
}

pub fn path_not_in_diff() -> Vec<Diagnostic> {
    let mut c = root();
    c.insert("path".into(), json!("src/b.kt"));
    c.insert("side".into(), json!("RIGHT"));
    c.insert("line".into(), json!(11));
    check(Value::Object(c))
}

pub fn line_not_in_hunk() -> Vec<Diagnostic> {
    let mut c = root();
    c.insert("path".into(), json!("src/a.kt"));
    c.insert("side".into(), json!("RIGHT"));
    c.insert("line".into(), json!(13));
    check(Value::Object(c))
}

pub fn start_line_not_in_hunk() -> Vec<Diagnostic> {
    let mut c = root();
    c.insert("path".into(), json!("src/a.kt"));
    c.insert("side".into(), json!("RIGHT"));
    c.insert("line".into(), json!(12));
    c.insert("start_side".into(), json!("RIGHT"));
    c.insert("start_line".into(), json!(9));
    check(Value::Object(c))
}
