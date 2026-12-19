//! What `gitleaks git --verbose` found, without the secrets themselves.

/// How many findings an item lists.
pub const SHOWN: usize = 20;

/// One finding's place: never its `Finding:` or `Secret:` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub file: String,
    pub line: String,
    pub rule: String,
    pub commit: Option<String>,
}

/// Every block of `--verbose` output that names a file and a rule, in the order printed.
pub fn findings(text: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut block: Vec<(&str, &str)> = Vec::new();
    let mut finish = |block: &mut Vec<(&str, &str)>| {
        let field = |key: &str| {
            block
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        };
        if let (Some(file), Some(rule)) = (field("File"), field("RuleID")) {
            found.push(Finding {
                file,
                line: field("Line").unwrap_or_default(),
                rule,
                commit: field("Commit").filter(|c| !c.is_empty()),
            });
        }
        block.clear();
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            // A multi-line match continues its `Finding:` line; only a blank line ends a block.
            if line.trim().is_empty() {
                finish(&mut block);
            }
            continue;
        };
        let key = key.trim();
        if key == "Finding" {
            finish(&mut block);
        }
        // Log lines (`2:16AM INF …`) split at a colon too, but their key isn't one word.
        if key.chars().all(|c| c.is_ascii_alphabetic()) && !key.is_empty() {
            block.push((key, value.trim()));
        } else {
            finish(&mut block);
        }
    }
    finish(&mut block);
    found
}

/// `<file>:<line> <rule> (<commit, 8 chars>)` per finding, at most [`SHOWN`], then
/// `… and N more`.
pub fn summary(findings: &[Finding]) -> Vec<String> {
    let mut lines: Vec<String> = findings
        .iter()
        .take(SHOWN)
        .map(|f| {
            let place = format!("{}:{} {}", f.file, f.line, f.rule);
            match &f.commit {
                Some(commit) => format!("{place} ({})", commit.chars().take(8).collect::<String>()),
                None => place,
            }
        })
        .collect();
    if findings.len() > SHOWN {
        lines.push(format!("… and {} more", findings.len() - SHOWN));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What gitleaks 8.21.2 prints for `git --no-banner --no-color --redact --verbose` on a
    /// repository with two secrets in one commit, stdout then stderr.
    const REAL: &str = "\
Finding:     REDACTED
Secret:      REDACTED
RuleID:      aws-access-token
Entropy:     4.121928
File:        config.ini
Line:        1
Commit:      c4f0cb428f0ed9ee6a5c7da7609648a9252bbe15
Author:      t
Email:       t@example.com
Date:        2026-12-19T02:15:08Z
Fingerprint: c4f0cb428f0ed9ee6a5c7da7609648a9252bbe15:config.ini:aws-access-token:1

Finding:     REDACTED
Secret:      REDACTED
RuleID:      github-pat
Entropy:     4.815311
File:        config.ini
Line:        3
Commit:      c4f0cb428f0ed9ee6a5c7da7609648a9252bbe15
Author:      t
Email:       t@example.com
Date:        2026-12-19T02:15:08Z
Fingerprint: c4f0cb428f0ed9ee6a5c7da7609648a9252bbe15:config.ini:github-pat:3

2:16AM INF 1 commits scanned.
2:16AM INF scan completed in 4.68ms
2:16AM WRN leaks found: 2
";

    #[test]
    fn one_line_per_finding_without_the_secret() {
        let found = findings(REAL);
        assert_eq!(
            summary(&found),
            vec![
                "config.ini:1 aws-access-token (c4f0cb42)",
                "config.ini:3 github-pat (c4f0cb42)",
            ]
        );
    }

    #[test]
    fn a_finding_without_a_commit_has_no_parentheses() {
        let text = "Finding: x\nSecret: y\nRuleID: generic-api-key\nFile: a b/c.env\nLine: 7\n";
        assert_eq!(
            summary(&findings(text)),
            vec!["a b/c.env:7 generic-api-key"]
        );
    }

    #[test]
    fn at_most_twenty_then_how_many_more() {
        let text: String = (1..=23)
            .map(|n| {
                format!(
                    "Finding: x\nSecret: y\nRuleID: r\nFile: f\nLine: {n}\nCommit: 0123456789\n\n"
                )
            })
            .collect();
        let lines = summary(&findings(&text));
        assert_eq!(lines.len(), SHOWN + 1);
        assert_eq!(lines[0], "f:1 r (01234567)");
        assert_eq!(lines[SHOWN - 1], "f:20 r (01234567)");
        assert_eq!(lines[SHOWN], "… and 3 more");
    }

    #[test]
    fn log_lines_alone_are_no_findings() {
        assert!(findings("2:16AM INF 1 commits scanned.\n2:16AM WRN leaks found: 2\n").is_empty());
        assert!(findings("Finding: x\nSecret: y\n").is_empty());
    }
}
