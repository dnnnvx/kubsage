//! Splits Markdown docs into sections small enough to search and to fit in the prompt.

use std::mem;

/// Longer sections are cut at paragraph breaks, so the top 3 chunks stay around 1000 tokens.
pub const MAX_WORDS: usize = 250;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub file: String,
    /// The headings above the text, e.g. `Storage > RustFS`; empty before the first heading.
    pub path: String,
    pub text: String,
}

/// Splits at `#`, `##` and `###` headings. Deeper headings stay in their section's text.
pub fn split(file: &str, markdown: &str) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut headings: Vec<(usize, &str)> = Vec::new();
    let mut section = Section::default();
    for line in markdown.lines() {
        if !section.in_code
            && let Some((level, title)) = heading(line)
        {
            section.flush(file, &headings, &mut chunks);
            headings.retain(|&(above, _)| above < level);
            headings.push((level, title));
            continue;
        }
        section.push(line);
    }
    section.flush(file, &headings, &mut chunks);
    chunks
}

/// `(level, title)` of a `#`–`###` heading line.
fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    let title = line[level..].strip_prefix(' ')?.trim();
    ((1..=3).contains(&level) && !title.is_empty()).then_some((level, title))
}

/// The text under the current heading, as paragraphs.
#[derive(Default)]
struct Section {
    paragraphs: Vec<String>,
    current: String,
    /// Inside a fenced code block, where `#` starts a shell comment, not a heading,
    /// and a blank line doesn't end the paragraph (cutting there would split the block).
    in_code: bool,
}

impl Section {
    fn push(&mut self, line: &str) {
        // Indented too: fences inside list items are indented.
        if line.trim_start().starts_with("```") {
            self.in_code = !self.in_code;
        }
        if line.trim().is_empty() && !self.in_code {
            self.end_paragraph();
        } else {
            self.current.push_str(line);
            self.current.push('\n');
        }
    }

    fn end_paragraph(&mut self) {
        if !self.current.trim().is_empty() {
            self.paragraphs.push(mem::take(&mut self.current));
        }
        self.current.clear();
    }

    /// Emits the section as chunks of up to `MAX_WORDS`; a longer single paragraph stays whole.
    fn flush(&mut self, file: &str, headings: &[(usize, &str)], chunks: &mut Vec<Chunk>) {
        self.end_paragraph();
        let path = headings
            .iter()
            .map(|&(_, title)| title)
            .collect::<Vec<_>>()
            .join(" > ");
        let mut text = String::new();
        let mut words = 0;
        let mut emit = |text: &mut String| {
            chunks.push(Chunk {
                file: file.to_owned(),
                path: path.clone(),
                text: mem::take(text).trim_end().to_owned(),
            });
        };
        for paragraph in self.paragraphs.drain(..) {
            let count = paragraph.split_whitespace().count();
            if words > 0 && words + count > MAX_WORDS {
                emit(&mut text);
                words = 0;
            }
            if words > 0 {
                text.push('\n');
            }
            text.push_str(&paragraph);
            words += count;
        }
        if words > 0 {
            emit(&mut text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths_and_texts(markdown: &str) -> Vec<(String, String)> {
        split("a.md", markdown)
            .into_iter()
            .map(|chunk| (chunk.path, chunk.text))
            .collect()
    }

    #[test]
    fn splits_at_headings_and_keeps_their_path() {
        let markdown = "intro\n\
                        # Storage\n\
                        ## RustFS\n\
                        single replica\n\
                        #### Detail\n\
                        stays in RustFS\n\
                        ### Backups\n\
                        none\n\
                        ## Piraeus\n\
                        two replicas\n\
                        #not a heading\n";
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|&(path, text)| (path.to_owned(), text.to_owned()))
                .collect()
        };
        assert_eq!(
            paths_and_texts(markdown),
            pairs(&[
                ("", "intro"),
                (
                    "Storage > RustFS",
                    "single replica\n#### Detail\nstays in RustFS"
                ),
                ("Storage > RustFS > Backups", "none"),
                ("Storage > Piraeus", "two replicas\n#not a heading"),
            ])
        );
    }

    #[test]
    fn hash_and_blank_lines_in_code_stay_in_the_block() {
        let markdown = "## Debugging\n\
                        - run:\n  ```bash\n  # list pods\n\n  kubectl get pods\n  ```\n\
                        done\n";
        assert_eq!(
            paths_and_texts(markdown),
            [(
                "Debugging".to_owned(),
                "- run:\n  ```bash\n  # list pods\n\n  kubectl get pods\n  ```\ndone".to_owned()
            )]
        );
    }

    #[test]
    fn cuts_long_sections_at_paragraphs() {
        let paragraph = |word: &str, count: usize| vec![word; count].join(" ");
        let markdown = format!(
            "# Long\n{}\n\n{}\n\n{}\n",
            paragraph("a", 200),
            paragraph("b", 100),
            paragraph("c", MAX_WORDS + 50),
        );
        let chunks = split("a.md", &markdown);
        let words: Vec<usize> = chunks
            .iter()
            .map(|chunk| chunk.text.split_whitespace().count())
            .collect();
        // a+b would be 300, so b starts a chunk; c is one paragraph over the limit and stays whole.
        assert_eq!(words, [200, 100, MAX_WORDS + 50]);
        assert!(chunks.iter().all(|chunk| chunk.path == "Long"));
    }

    #[test]
    fn eval_docs_split_cleanly() -> std::io::Result<()> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/eval/docs");
        let mut total = 0;
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let markdown = std::fs::read_to_string(&path)?;
            for chunk in split(&path.display().to_string(), &markdown) {
                total += 1;
                let fences = chunk
                    .text
                    .lines()
                    .filter(|line| line.trim_start().starts_with("```"))
                    .count();
                assert!(fences % 2 == 0, "unbalanced code block in {chunk:?}");
                assert!(!chunk.text.trim().is_empty(), "empty {chunk:?}");
            }
        }
        assert!(total > 13, "expected several chunks per file, got {total}");
        Ok(())
    }
}
