//! Names of tables and columns. DuckDB does not tell `Name` and `name` apart, so neither do we.

use std::collections::HashSet;

/// Characters. A name of the catalog may have 1024 bytes.
const MAX_NAME_CHARS: usize = 200;

/// Makes each name unique, readable and not empty. `fallback` names the ones without a name,
/// counted from 1, and `suffix` the second use of a name.
pub fn unique(
    names: impl IntoIterator<Item = String>,
    fallback: &str,
    suffix: impl Fn(&str, usize) -> String,
) -> Vec<String> {
    let mut used = HashSet::new();
    names
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let mut name = clean(&name);
            if name.is_empty() {
                name = format!("{fallback}_{}", index + 1);
            }
            let mut candidate = name.clone();
            let mut number = 2;
            while !used.insert(candidate.to_lowercase()) {
                candidate = suffix(&name, number);
                number += 1;
            }
            candidate
        })
        .collect()
}

pub fn columns(names: impl IntoIterator<Item = String>) -> Vec<String> {
    unique(names, "column", |name, number| format!("{name}_{number}"))
}

pub fn tables(names: impl IntoIterator<Item = String>) -> Vec<String> {
    unique(names, "table", |name, number| format!("{name} ({number})"))
}

/// Line breaks and other control characters become spaces.
fn clean(name: &str) -> String {
    let spaced: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<&str> = spaced.split_whitespace().collect();
    words.join(" ").chars().take(MAX_NAME_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_repeated_names_are_made_unique() {
        let names = ["id", "", "ID", "Họ và\ntên", "id"].map(str::to_owned);
        assert_eq!(
            columns(names),
            ["id", "column_2", "ID_2", "Họ và tên", "id_3"]
        );
        assert_eq!(
            tables(["Sales".to_owned(), "sales".to_owned()]),
            ["Sales", "sales (2)"]
        );
    }
}
