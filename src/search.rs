//! Keyword search over the chunks: SQLite FTS5 in memory, ranked with BM25.

use rusqlite::{Connection, params};

use crate::chunk::Chunk;

/// Search results are indices into the chunks the index was built from.
pub struct Index {
    db: Connection,
}

impl Index {
    pub fn build(chunks: &[Chunk]) -> rusqlite::Result<Self> {
        let db = Connection::open_in_memory()?;
        // porter: English stemming, so "backups" finds "backup". The questions are English only.
        db.execute_batch(
            "CREATE VIRTUAL TABLE chunks USING fts5(path, text, tokenize = 'porter unicode61');",
        )?;
        {
            let mut insert =
                db.prepare("INSERT INTO chunks (rowid, path, text) VALUES (?1, ?2, ?3)")?;
            for (i, chunk) in chunks.iter().enumerate() {
                insert.execute(params![sql_int(i)?, chunk.path, chunk.text])?;
            }
        }
        Ok(Self { db })
    }

    /// The `k` chunks that best match `question`, best first; empty when no word matches.
    pub fn top(&self, question: &str, k: usize) -> rusqlite::Result<Vec<usize>> {
        let Some(query) = match_query(question) else {
            return Ok(Vec::new());
        };
        // bm25() is lowest for the best match. A word in the heading path counts twice one in the text.
        let mut select = self.db.prepare_cached(
            "SELECT rowid FROM chunks WHERE chunks MATCH ?1 ORDER BY bm25(chunks, 2.0, 1.0) LIMIT ?2",
        )?;
        let rows = select.query_map(params![query, sql_int(k)?], |row| row.get::<_, i64>(0))?;
        let mut found = Vec::new();
        for row in rows {
            found.extend(usize::try_from(row?).ok());
        }
        Ok(found)
    }
}

/// SQLite integers are i64; rusqlite has no conversion for usize.
fn sql_int(n: usize) -> rusqlite::Result<i64> {
    i64::try_from(n).map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))
}

/// The question as an FTS5 query: each word quoted, joined with OR, ranked by BM25.
///
/// MATCH parses its own query language, and a bound parameter doesn't escape it: raw, a trailing
/// `?` or an apostrophe is a syntax error, `word:` filters on a column and `NOT` excludes. Splitting
/// on everything but letters and digits leaves no `"` to escape, and matches how FTS5's tokenizer
/// splits the docs. OR rather than the implicit AND, which would need every word in one chunk.
fn match_query(question: &str) -> Option<String> {
    let words: Vec<String> = question
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| format!("\"{word}\""))
        .collect();
    (!words.is_empty()).then(|| words.join(" OR "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(file: &str, path: &str, text: &str) -> Chunk {
        Chunk {
            file: file.to_owned(),
            path: path.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn quotes_every_word() {
        assert_eq!(
            match_query("What do I touch?").as_deref(),
            Some(r#""What" OR "do" OR "I" OR "touch""#)
        );
        assert_eq!(
            match_query(r#"storage: NOT "rustfs"* (can't)"#).as_deref(),
            Some(r#""storage" OR "NOT" OR "rustfs" OR "can" OR "t""#)
        );
        assert_eq!(match_query(" ?! ``` # "), None);
    }

    #[test]
    fn ranks_rare_words_and_headings_first() -> rusqlite::Result<()> {
        let chunks = [
            chunk(
                "storage.md",
                "Storage > RustFS",
                "single replica, rebuildable data",
            ),
            chunk(
                "cicd.md",
                "CI/CD",
                "the pipeline pushes images to the registry",
            ),
            chunk("debugging.md", "Debugging", "rustfs shows up in its logs"),
        ];
        let index = Index::build(&chunks)?;
        let files = |question: &str| -> rusqlite::Result<Vec<&str>> {
            Ok(index
                .top(question, 3)?
                .into_iter()
                .map(|i| chunks[i].file.as_str())
                .collect())
        };
        // Both have rustfs once and no other word of the question; the heading match wins.
        // In a corpus this small every word is rare, so a shared "is" would outweigh the heading.
        assert_eq!(
            files("Is RustFS good for backups?")?,
            ["storage.md", "debugging.md"]
        );
        // Stemming: "pushing" finds "pushes".
        assert_eq!(files("who is pushing images")?, ["cicd.md"]);
        assert!(files("watts")?.is_empty());
        Ok(())
    }

    #[test]
    fn hostile_questions_dont_error() -> rusqlite::Result<()> {
        let index = Index::build(&[chunk("a.md", "A", "text")])?;
        for question in [
            "what?",
            "it's",
            "a: b",
            "NEAR(a b)",
            "\"",
            "*",
            "-x",
            "^a",
            "AND OR NOT",
            "",
        ] {
            index.top(question, 3)?;
        }
        Ok(())
    }
}
