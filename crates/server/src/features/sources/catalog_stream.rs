//! Reads the tables that a runner sends as lines of JSON.

use data2dash_protocol::{
    catalog::{CatalogCheck, CatalogError, MAX_CATALOG_BYTES, MAX_CATALOG_RECORD_BYTES},
    sources::DiscoveredTable,
};

/// Looks at each byte once, and holds at most one unfinished line.
#[derive(Default)]
pub struct CatalogStream {
    unfinished: Vec<u8>,
    received: usize,
    check: CatalogCheck,
    tables: Vec<DiscoveredTable>,
}

impl CatalogStream {
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), CatalogError> {
        self.received += chunk.len();
        if self.received > MAX_CATALOG_BYTES {
            return Err(CatalogError::TooLarge);
        }
        let mut rest = chunk;
        while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
            self.extend(&rest[..end])?;
            self.finish_line()?;
            rest = &rest[end + 1..];
        }
        self.extend(rest)
    }

    pub fn finish(mut self) -> Result<Vec<DiscoveredTable>, CatalogError> {
        self.finish_line()?;
        Ok(self.tables)
    }

    pub fn table_count(&self) -> u64 {
        self.tables.len() as u64
    }

    fn extend(&mut self, bytes: &[u8]) -> Result<(), CatalogError> {
        if self.unfinished.len() + bytes.len() > MAX_CATALOG_RECORD_BYTES {
            return Err(CatalogError::TooLarge);
        }
        self.unfinished.extend_from_slice(bytes);
        Ok(())
    }

    fn finish_line(&mut self) -> Result<(), CatalogError> {
        if self.unfinished.is_empty() {
            return Ok(());
        }
        let table = serde_json::from_slice(&self.unfinished)
            .map_err(|_| CatalogError::Invalid("a line is not a table"))?;
        self.unfinished.clear();
        self.check.add(&table)?;
        self.tables.push(table);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIECE: usize = 256 * 1024;

    fn line(name: &str) -> String {
        format!(r#"{{"database_name":"","schema_name":"","name":"{name}","kind":"table"}}"#)
    }

    #[test]
    fn lines_may_be_cut_anywhere() {
        let text = format!("{}\n\n{}\n{}", line("a"), line("b"), line("c"));
        for size in 1..text.len() {
            let mut stream = CatalogStream::default();
            for chunk in text.as_bytes().chunks(size) {
                stream.push(chunk).unwrap();
            }
            let tables = stream.finish().unwrap();
            let names: Vec<_> = tables.iter().map(|table| &*table.name).collect();
            assert_eq!(names, ["a", "b", "c"]);
        }
    }

    #[test]
    fn an_endless_line_is_refused_at_the_limit() {
        let mut stream = CatalogStream::default();
        let piece = vec![b' '; PIECE];
        for _ in 0..MAX_CATALOG_RECORD_BYTES / PIECE {
            stream.push(&piece).unwrap();
        }
        assert_eq!(stream.push(&piece), Err(CatalogError::TooLarge));
        assert!(stream.unfinished.len() <= MAX_CATALOG_RECORD_BYTES);
    }

    #[test]
    fn all_lines_together_are_limited() {
        let mut stream = CatalogStream::default();
        let piece = vec![b'\n'; PIECE];
        for _ in 0..MAX_CATALOG_BYTES / PIECE {
            stream.push(&piece).unwrap();
        }
        assert_eq!(stream.push(&piece), Err(CatalogError::TooLarge));
    }

    #[test]
    fn a_line_that_is_not_a_table_is_refused() {
        let mut stream = CatalogStream::default();
        assert!(matches!(
            stream.push(b"{}\n"),
            Err(CatalogError::Invalid(_))
        ));
    }
}
