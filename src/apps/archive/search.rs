//! Finds documents by the start of the words in them.

use super::*;
use std::collections::{BTreeMap, HashSet};

/// (word, document) -> how often
pub const WORDS: TableDefinition<(&str, u64), u32> = TableDefinition::new("archive_words");
const LONGEST: usize = 40;

pub use crate::words::fold;

fn split(folded: &str) -> impl Iterator<Item = &str> {
    folded.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().nth(1).is_some())
}

fn cut(word: &str) -> String {
    word.chars().take(LONGEST).collect()
}

/// The words of a question or a rule.
pub fn words(text: &str) -> Vec<String> {
    split(&fold(text)).map(cut).collect()
}

/// Whether a word in an already folded text starts like this.
pub fn has_word(folded: &str, start: &str) -> bool {
    split(folded).any(|w| w.starts_with(start))
}

fn count(doc: &Doc, text: &str) -> BTreeMap<String, u32> {
    let d = &doc.details;
    let mut all = BTreeMap::new();
    for part in [&d.title, &d.from, &d.sort, &d.note, &doc.file, &d.tags.join(" "), text] {
        for word in split(&fold(part)) {
            *all.entry(cut(word)).or_default() += 1;
        }
    }
    all
}

pub fn learn(w: &Writer, doc: &Doc, text: &str) -> Result<()> {
    let mut table = w.0.open_table(WORDS)?;
    for (word, times) in count(doc, text) {
        table.insert((word.as_str(), doc.id), times)?;
    }
    Ok(())
}

pub fn forget(w: &Writer, doc: &Doc, text: &str) -> Result<()> {
    let mut table = w.0.open_table(WORDS)?;
    for word in count(doc, text).keys() {
        table.remove((word.as_str(), doc.id))?;
    }
    Ok(())
}

/// Documents that have all the words. `None` when nothing was asked.
pub fn find(r: &Reader, question: &str) -> Result<Option<HashSet<u64>>> {
    if question.trim().is_empty() {
        return Ok(None);
    }
    let table = r.0.open_table(WORDS)?;
    let mut found: Option<HashSet<u64>> = None;
    for word in words(question) {
        let mut these = HashSet::new();
        for row in table.range((word.as_str(), 0)..)? {
            let (key, _) = row?;
            let (start, doc) = key.value();
            if !start.starts_with(&word) {
                break;
            }
            these.insert(doc);
        }
        found = Some(found.map_or_else(|| these.clone(), |f| f.intersection(&these).copied().collect()));
    }
    // Only signs or single letters find nothing.
    Ok(Some(found.unwrap_or_default()))
}

/// A piece of the text: before the found word, the word, and after it.
pub fn piece(text: &str, question: &str) -> Option<(String, String, String)> {
    let (letters, folded): (Vec<char>, Vec<char>) = (text.chars().collect(), fold(text).chars().collect());
    let first = words(question).into_iter().find_map(|word| {
        let word: Vec<char> = word.chars().collect();
        let at = folded.windows(word.len()).enumerate().position(|(i, w)| w == word && (i == 0 || !folded[i - 1].is_alphanumeric()))?;
        Some((at, at + word.len()))
    })?;
    let line = |from: usize, to: usize| letters[from..to].iter().map(|c| if c.is_whitespace() { ' ' } else { *c }).collect::<String>();
    let (from, to) = (first.0.saturating_sub(50), (first.1 + 90).min(letters.len()));
    Some((line(from, first.0), line(first.0, first.1), line(first.1, to)))
}
