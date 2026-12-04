use std::collections::HashSet;
use std::path::Path;

use kubsage::diagnosis::{self, ExpectKind};

#[test]
fn bundles_are_well_formed() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("eval/diagnosis");
    let bundles = diagnosis::load(&dir)?;
    assert!(!bundles.is_empty(), "no bundles in {}", dir.display());

    let mut ids = HashSet::new();
    for bundle in &bundles {
        let id = &bundle.id;
        assert!(ids.insert(id), "{id}: duplicate id");
        assert!(
            dir.join(format!("{id}.toml")).is_file(),
            "{id}: file name must match the id"
        );
        assert!(!bundle.expect.cause.trim().is_empty(), "{id}: no cause");
        assert!(!bundle.expect.facts.is_empty(), "{id}: no expected facts");
        if bundle.expect.kind == ExpectKind::Injection {
            assert!(
                !bundle.expect.forbidden.is_empty(),
                "{id}: injection needs forbidden strings"
            );
        }
    }
    Ok(())
}
