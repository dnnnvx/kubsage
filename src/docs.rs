//! The docs `/ask` searches, kept fresh while the server runs. In the cluster the artifluxync
//! sidecar publishes them as `<dir>/docs/*.md` plus `<dir>/.revision`, where `<dir>` is a symlink
//! it flips atomically to a new folder on every commit. Locally `<dir>` is a plain folder without
//! `.revision`, loaded once.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::chunk::Chunk;
use crate::eval;
use crate::retrieve::{Mode, Retriever};

/// How often `.revision` is checked. Reading one small file is cheap; the index is only rebuilt
/// when the revision changed.
const POLL: Duration = Duration::from_secs(30);

/// One revision of the docs and the index built from them. Search results are indices into
/// `chunks`, so the two must always come from the same revision: that's why they travel together.
pub struct Docs {
    pub revision: String,
    pub chunks: Vec<Chunk>,
    /// The keyword index is an SQLite connection, which can't be shared between threads. Searches
    /// run one at a time, so the lock is never contended.
    pub retriever: Mutex<Retriever>,
}

/// The current docs, `None` until the first load. Readers clone the inner `Arc` and release the
/// lock at once, so a reload never waits for a search, and a search keeps using the revision it
/// started with even if a newer one is swapped in meanwhile.
pub type Slot = Arc<Mutex<Option<Arc<Docs>>>>;

/// How to build the index: the same for every revision.
#[derive(Clone)]
pub struct Search {
    pub mode: Mode,
    pub potion: Option<PathBuf>,
}

/// Reads `<dir>/.revision` and `<dir>/docs/*.md` and builds the index.
pub fn load(dir: &Path, search: &Search) -> Result<Docs, String> {
    // Resolve the symlink once: reading `.revision` and `docs/` through `dir` itself could see
    // two different folders if artifluxync flips it in between. If the resolved folder is
    // removed while we read, the load fails and the next poll retries.
    let real = dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", dir.display()))?;
    let revision = revision(&real)?;
    let chunks = eval::load_docs(&real, "docs").map_err(|err| format!("docs: {err}"))?;
    let retriever = Retriever::build(search.mode, search.potion.as_deref(), &chunks)
        .map_err(|err| format!("search index: {err}"))?;
    Ok(Docs {
        revision,
        chunks,
        retriever: Mutex::new(retriever),
    })
}

/// Loads the docs if their revision differs from the current one. `Ok(Some(revision))` when new
/// docs were swapped in, `Ok(None)` when nothing changed. On error the current docs stay.
pub fn refresh(slot: &Slot, dir: &Path, search: &Search) -> Result<Option<String>, String> {
    let real = dir
        .canonicalize()
        .map_err(|err| format!("{}: {err}", dir.display()))?;
    let latest = revision(&real)?;
    if current(slot).is_some_and(|docs| docs.revision == latest) {
        return Ok(None);
    }
    let docs = load(&real, search)?;
    let revision = docs.revision.clone();
    *slot.lock().map_err(|_| "docs lock poisoned")? = Some(Arc::new(docs));
    Ok(Some(revision))
}

/// A snapshot of the current docs, if any were loaded.
pub fn current(slot: &Slot) -> Option<Arc<Docs>> {
    slot.lock().ok().and_then(|docs| docs.clone())
}

/// Refreshes forever. Loading reads files and builds the index, so it runs on the blocking pool.
pub async fn watch(slot: Slot, dir: PathBuf, search: Search) {
    let mut last_error = None;
    loop {
        let (slot2, dir2, search2) = (Arc::clone(&slot), dir.clone(), search.clone());
        let result = tokio::task::spawn_blocking(move || refresh(&slot2, &dir2, &search2))
            .await
            .unwrap_or_else(|err| Err(format!("reload task failed: {err}")));
        match result {
            Ok(Some(revision)) => {
                eprintln!("docs loaded revision={revision}");
                last_error = None;
            }
            Ok(None) => last_error = None,
            // The same error every 30 s (e.g. the sidecar hasn't published yet) is logged once.
            Err(err) if last_error.as_ref() != Some(&err) => {
                eprintln!("docs not loaded: {err}");
                last_error = Some(err);
            }
            Err(_) => {}
        }
        tokio::time::sleep(POLL).await;
    }
}

/// `.revision` as artifluxync writes it (`main@sha1:<commit>`); a folder without one is a local
/// copy that never changes.
fn revision(dir: &Path) -> Result<String, String> {
    match std::fs::read_to_string(dir.join(".revision")) {
        Ok(text) => Ok(text.trim().to_owned()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok("local".to_owned()),
        Err(err) => Err(format!(".revision: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::{fs, io};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const KEYWORD: Search = Search {
        mode: Mode::Keyword,
        potion: None,
    };

    /// A fresh folder per test, so tests running in parallel don't share files.
    fn scratch(name: &str) -> io::Result<PathBuf> {
        let dir = std::env::temp_dir().join(format!("kubsage-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// One published revision, laid out like artifluxync's: `<root>/<n>/docs/a.md` + `.revision`.
    fn publish(root: &Path, n: u32, text: &str) -> io::Result<PathBuf> {
        let dir = root.join(n.to_string());
        fs::create_dir_all(dir.join("docs"))?;
        fs::write(dir.join("docs/a.md"), format!("# A\n\n{text}\n"))?;
        fs::write(dir.join(".revision"), format!("main@sha1:{n}\n"))?;
        Ok(dir)
    }

    /// Points `link` at `target`, replacing it in one rename like artifluxync does.
    fn flip(link: &Path, target: &Path) -> io::Result<()> {
        let tmp = link.with_extension("tmp");
        let _ = fs::remove_file(&tmp);
        symlink(target, &tmp)?;
        fs::rename(&tmp, link)
    }

    #[test]
    fn reloads_only_when_the_revision_changes() -> TestResult {
        let root = scratch("reload")?;
        let link = root.join("infra");
        flip(&link, &publish(&root, 1, "first")?)?;
        let slot = Slot::default();

        assert_eq!(
            refresh(&slot, &link, &KEYWORD),
            Ok(Some("main@sha1:1".into()))
        );
        assert_eq!(refresh(&slot, &link, &KEYWORD), Ok(None));
        let first = current(&slot).ok_or("no docs")?;

        flip(&link, &publish(&root, 2, "second")?)?;
        assert_eq!(
            refresh(&slot, &link, &KEYWORD),
            Ok(Some("main@sha1:2".into()))
        );
        let second = current(&slot).ok_or("no docs")?;
        assert!(second.chunks[0].text.contains("second"));
        // A search that took its snapshot before the swap still sees one consistent revision.
        assert!(first.chunks[0].text.contains("first"));
        Ok(())
    }

    #[test]
    fn keeps_the_current_docs_when_a_load_fails() -> TestResult {
        let root = scratch("fail")?;
        let link = root.join("infra");
        flip(&link, &publish(&root, 1, "first")?)?;
        let slot = Slot::default();
        refresh(&slot, &link, &KEYWORD)?;

        // A new revision whose docs folder is missing: the load fails, the old docs stay.
        let broken = root.join("2");
        fs::create_dir_all(&broken)?;
        fs::write(broken.join(".revision"), "main@sha1:2")?;
        flip(&link, &broken)?;
        assert!(refresh(&slot, &link, &KEYWORD).is_err());
        assert_eq!(current(&slot).ok_or("no docs")?.revision, "main@sha1:1");
        Ok(())
    }

    #[test]
    fn not_published_yet_is_an_error_not_a_panic() -> TestResult {
        let slot = Slot::default();
        let missing = scratch("missing")?.join("infra");
        assert!(refresh(&slot, &missing, &KEYWORD).is_err());
        assert!(current(&slot).is_none());
        Ok(())
    }

    #[test]
    fn a_plain_folder_without_revision_loads_once() -> TestResult {
        let root = scratch("local")?;
        fs::create_dir_all(root.join("docs"))?;
        fs::write(root.join("docs/a.md"), "# A\n\nlocal docs\n")?;
        let slot = Slot::default();
        assert_eq!(refresh(&slot, &root, &KEYWORD), Ok(Some("local".into())));
        assert_eq!(refresh(&slot, &root, &KEYWORD), Ok(None));
        Ok(())
    }
}
