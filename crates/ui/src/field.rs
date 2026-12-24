//! Single-line text field.

use std::ops::Range;

/// Maximum length in bytes: the request must fit in one message to the service.
const MAX: usize = 1000;

#[derive(Default, Clone)]
pub struct Field {
    text: String,
    /// Positions in bytes, always between characters.
    caret: usize,
    anchor: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Char,
    Word,
    All,
}

impl Field {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn selection(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection()]
    }

    pub fn at_end(&self) -> bool {
        self.selection() == (self.text.len()..self.text.len())
    }

    pub fn set(&mut self, text: &str) {
        self.text.clear();
        (self.caret, self.anchor) = (0, 0);
        self.insert(text);
    }

    /// Replaces the selection with `s`, without control characters.
    pub fn insert(&mut self, s: &str) {
        let sel = self.selection();
        let mut room = MAX - (self.text.len() - sel.len());
        let clean: String = s
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take_while(|c| {
                let fits = c.len_utf8() <= room;
                room = room.saturating_sub(c.len_utf8());
                fits
            })
            .collect();
        self.text.replace_range(sel.clone(), &clean);
        self.caret = sel.start + clean.len();
        self.anchor = self.caret;
    }

    fn target(&self, step: Step, forward: bool) -> usize {
        let (before, after) = self.text.split_at(self.caret);
        match (step, forward) {
            (Step::All, false) => 0,
            (Step::All, true) => self.text.len(),
            (Step::Char, false) => before.char_indices().next_back().map_or(0, |(i, _)| i),
            (Step::Char, true) => self.caret + after.chars().next().map_or(0, char::len_utf8),
            (Step::Word, false) => before.trim_end().rfind(char::is_whitespace).map_or(0, |i| {
                i + before[i..].chars().next().map_or(0, char::len_utf8)
            }),
            (Step::Word, true) => {
                let word = after.find(char::is_whitespace).unwrap_or(after.len());
                let gap = after[word..].len() - after[word..].trim_start().len();
                self.caret + word + gap
            }
        }
    }

    pub fn move_caret(&mut self, step: Step, forward: bool, select: bool) {
        let sel = self.selection();
        self.caret = if !select && !sel.is_empty() && step == Step::Char {
            if forward { sel.end } else { sel.start }
        } else {
            self.target(step, forward)
        };
        if !select {
            self.anchor = self.caret;
        }
    }

    /// Puts the caret at `at`, which must be between two characters.
    pub fn place(&mut self, at: usize, select: bool) {
        if self.text.is_char_boundary(at) {
            self.caret = at;
            if !select {
                self.anchor = at;
            }
        }
    }

    /// Erases the selection or, if there is none, to one side. Says if anything changed.
    pub fn erase(&mut self, step: Step, forward: bool) -> bool {
        if self.selection().is_empty() {
            self.caret = self.target(step, forward);
        }
        let changed = !self.selection().is_empty();
        self.insert("");
        changed
    }

    pub fn select_all(&mut self) {
        (self.anchor, self.caret) = (0, self.text.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_respecting_characters() {
        let mut f = Field::default();
        f.set("año ñandú");
        assert!(f.at_end());
        f.move_caret(Step::Word, false, false);
        assert_eq!(f.caret(), "año ".len());
        f.move_caret(Step::Char, true, true);
        assert_eq!(f.selected(), "ñ");
        f.insert("N");
        assert_eq!(f.text(), "año Nandú");
        assert!(f.erase(Step::Word, false));
        assert_eq!(f.text(), "año andú");
        assert!(f.erase(Step::Word, false));
        assert_eq!(f.text(), "andú");
        assert!(!f.erase(Step::Char, false));
        f.select_all();
        assert!(f.erase(Step::Char, true));
        assert_eq!(f.text(), "");
        f.insert("a\nb\u{0}");
        assert_eq!(f.text(), "a b ");
    }

    #[test]
    fn limits_the_length() {
        let mut f = Field::default();
        f.insert(&"ñ".repeat(5_000));
        assert_eq!(f.text().len(), MAX);
        f.insert("x");
        assert_eq!(f.text().len(), MAX);
    }
}
