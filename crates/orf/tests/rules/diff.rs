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

/// The diff adds `src/new.kt` with three lines; line 4 is past its end.
pub fn line_not_in_file() -> Vec<Diagnostic> {
    let added = "\
diff --git a/src/new.kt b/src/new.kt
new file mode 100644
--- /dev/null
+++ b/src/new.kt
@@ -0,0 +1,3 @@
+one
+two
+three
";
    let view = json!({
        "format": "open-review-format",
        "version": "0.1",
        "diff": { "base": "b", "head": "h" },
        "comments": [{ "id": "c1", "author": { "type": "human", "name": "ann" }, "body": "x",
                       "path": "src/new.kt", "side": "RIGHT", "line": 4 }],
    });
    check_anchors(&view, &parse_unified_diff(added).expect("diff parses"))
}

pub fn selected_text_mismatch() -> Vec<Diagnostic> {
    let mut c = root();
    c.insert("path".into(), json!("src/a.kt"));
    c.insert("side".into(), json!("RIGHT"));
    c.insert("line".into(), json!(11));
    c.insert("selected_text".into(), json!("twelve"));
    check(Value::Object(c))
}
