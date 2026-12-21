//! An analyser's stdin.

use serde::Deserialize;

#[derive(Deserialize, Debug)]
pub(crate) struct Input {
    pub(crate) hunks: Vec<Hunk>,
}

#[derive(Deserialize, Debug)]
pub(crate) struct Hunk {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) new: Range,
    pub(crate) text: String,
}

#[derive(Deserialize, Debug)]
pub(crate) struct Range {
    pub(crate) start: u64,
    pub(crate) lines: u64,
}

impl Hunk {
    /// The numbers its added lines have in the new file.
    pub(crate) fn added(&self) -> Vec<u64> {
        let mut line = self.new.start;
        let mut added = Vec::new();
        for text in self.text.split('\n') {
            match text.as_bytes().first() {
                Some(b'-' | b'\\') => {}
                Some(b'+') => {
                    added.push(line);
                    line += 1;
                }
                _ => line += 1,
            }
        }
        added
    }

    /// Whether the file has nothing left on the new side at this hunk, as a deleted file.
    pub(crate) fn leaves_nothing(&self) -> bool {
        self.new.start == 0 && self.new.lines == 0
    }
}
