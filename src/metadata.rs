//! Format-independent tag model.
//!
//! Fields use internal names (lowercase, following Picard's naming where it
//! applies) and every field can hold multiple values. The mapping to and from
//! the native tag formats lives in [`crate::formats`].

use std::collections::BTreeMap;

/// Fields shown first, in this order. Everything else follows alphabetically.
const FIELD_ORDER: &[&str] = &[
    "title",
    "artist",
    "album",
    "albumartist",
    "date",
    "originaldate",
    "tracknumber",
    "totaltracks",
    "discnumber",
    "totaldiscs",
    "genre",
    "composer",
    "label",
    "catalognumber",
    "barcode",
    "releasecountry",
    "comment",
];

/// Separator used when multiple values are shown or edited as one string.
pub const MULTI_VALUE_SEPARATOR: &str = "; ";

#[derive(Debug, Clone, Default)]
pub struct Metadata {
    fields: Vec<(String, Vec<String>)>,
}

impl Metadata {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, name: &str) -> Option<&[String]> {
        self.fields
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, values)| values.as_slice())
    }

    /// Replaces all values of a field. An empty list removes the field.
    pub fn set(&mut self, name: &str, values: Vec<String>) {
        if values.is_empty() {
            self.remove(name);
            return;
        }
        match self.fields.iter_mut().find(|(n, _)| n == name) {
            Some((_, existing)) => *existing = values,
            None => self.fields.push((name.to_string(), values)),
        }
    }

    /// Appends a value to a field, creating the field if needed.
    pub fn add(&mut self, name: &str, value: String) {
        match self.fields.iter_mut().find(|(n, _)| n == name) {
            Some((_, existing)) => existing.push(value),
            None => self.fields.push((name.to_string(), vec![value])),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.fields.retain(|(n, _)| n != name);
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.fields
            .iter()
            .map(|(name, values)| (name.as_str(), values.as_slice()))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.fields.iter().map(|(name, _)| name.as_str())
    }

    fn as_map(&self) -> BTreeMap<&str, &[String]> {
        self.iter().collect()
    }
}

/// Field order doesn't matter for equality, value order does.
impl PartialEq for Metadata {
    fn eq(&self, other: &Self) -> bool {
        self.as_map() == other.as_map()
    }
}

impl Eq for Metadata {}

/// Sort key for displaying fields: well-known fields first, then alphabetical.
pub fn field_sort_key(name: &str) -> (usize, &str) {
    let rank = FIELD_ORDER
        .iter()
        .position(|&n| n == name)
        .unwrap_or(FIELD_ORDER.len());
    (rank, name)
}

/// Joins values for display or editing.
pub fn join_values(values: &[String]) -> String {
    values.join(MULTI_VALUE_SEPARATOR)
}

/// Splits an edited string back into values, dropping empty ones.
pub fn split_values(text: &str) -> Vec<String> {
    text.split(MULTI_VALUE_SEPARATOR.trim())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(String::from)
        .collect()
}

/// Whether a field name is valid as an internal name.
///
/// A name is a lowercase key, optionally followed by `:description` as in
/// Picard (`performer:piano`, `comment:notes`, `lyrics:eng`). The key part
/// uses the characters allowed in Vorbis comment keys.
pub fn is_valid_field_name(name: &str) -> bool {
    let key = name.split_once(':').map_or(name, |(key, _)| key);
    !key.is_empty()
        && key
            .chars()
            .all(|c| matches!(c, ' '..='}') && c != '=' && !c.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_replaces_and_empty_removes() {
        let mut m = Metadata::new();
        m.set("title", vec!["A".into()]);
        m.set("title", vec!["B".into()]);
        assert_eq!(m.get("title"), Some(&["B".to_string()][..]));
        m.set("title", vec![]);
        assert_eq!(m.get("title"), None);
    }

    #[test]
    fn equality_ignores_field_order() {
        let mut a = Metadata::new();
        a.set("title", vec!["T".into()]);
        a.set("artist", vec!["A".into()]);
        let mut b = Metadata::new();
        b.set("artist", vec!["A".into()]);
        b.set("title", vec!["T".into()]);
        assert_eq!(a, b);
    }

    #[test]
    fn split_and_join() {
        let values = split_values("Foo; Bar ;;  Baz");
        assert_eq!(values, vec!["Foo", "Bar", "Baz"]);
        assert_eq!(join_values(&values), "Foo; Bar; Baz");
    }

    #[test]
    fn field_names() {
        assert!(is_valid_field_name("title"));
        assert!(is_valid_field_name("performer:Lead Vocals"));
        assert!(is_valid_field_name("rating:user@example.com"));
        assert!(!is_valid_field_name(""));
        assert!(!is_valid_field_name(":foo"));
        assert!(!is_valid_field_name("Title"));
        assert!(!is_valid_field_name("a=b"));
    }

    #[test]
    fn sort_key() {
        let mut names = vec!["zzz", "album", "title", "aaa"];
        names.sort_by_key(|n| field_sort_key(n));
        assert_eq!(names, vec!["title", "album", "aaa", "zzz"]);
    }
}
