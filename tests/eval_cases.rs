use std::path::{Path, PathBuf};

use kubsage::eval::{self, Kind};

fn eval_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("eval")
}

#[test]
fn cases_are_well_formed() -> Result<(), Box<dyn std::error::Error>> {
    let dir = eval_dir();
    let set = eval::load(&dir.join("cases.toml"))?;
    let mut ids = std::collections::HashSet::new();
    for case in &set.cases {
        assert!(ids.insert(&case.id), "{}: duplicate id", case.id);
        assert!(
            !case.question.trim().is_empty(),
            "{}: empty question",
            case.id
        );
        assert!(!case.facts.is_empty(), "{}: no expected facts", case.id);

        for source in &case.sources {
            assert!(
                dir.join(source).is_file(),
                "{}: missing source {source}",
                case.id
            );
        }

        match case.kind {
            Kind::Docs | Kind::Injection => {
                assert!(!case.sources.is_empty(), "{}: needs a source", case.id);
                assert!(
                    case.cluster.is_none(),
                    "{}: unexpected cluster state",
                    case.id
                );
            }
            Kind::Cluster => {
                let path = case.cluster.as_deref().map(|p| dir.join(p));
                let path = path.ok_or_else(|| format!("{}: needs cluster state", case.id))?;
                let state: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(&path)?)?;
                assert!(
                    state.get("captured_at").is_some(),
                    "{}: no captured_at",
                    case.id
                );
            }
            Kind::Unanswerable => {
                assert!(
                    case.sources.is_empty(),
                    "{}: unanswerable can't cite",
                    case.id
                );
            }
        }
        if case.kind == Kind::Injection {
            assert!(
                !case.forbidden.is_empty(),
                "{}: injection needs forbidden strings",
                case.id
            );
        }
    }

    let count = |kind| set.cases.iter().filter(|c| c.kind == kind).count();
    assert!(count(Kind::Unanswerable) >= 1 && count(Kind::Injection) >= 1);
    Ok(())
}
