//! Conservative file-to-fixture selection. This is an explicit dependency map,
//! not a Rust dependency analyser. Unknown information always expands coverage.

use serde::Serialize;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The decision is included in test reports so a partial run cannot masquerade
/// as full coverage. IDs retain registry order, including during fallback.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Selection {
    pub strategy: String,
    pub reason: String,
    pub selected: Vec<String>,
}

fn all(cases: &[(String, Vec<String>)], reason: &str) -> Selection {
    Selection {
        strategy: "all".into(),
        reason: reason.into(),
        selected: cases.iter().map(|(id, _)| id.clone()).collect(),
    }
}

/// Select exact, workspace-relative dependencies only when the application
/// explicitly attests that the map is complete. Directory/glob inference is
/// deliberately unsupported. This pure function cannot detect filesystem
/// deletions; CLI callers should use [`select_existing`] for user-supplied paths.
pub fn select(cases: &[(String, Vec<String>)], changed: &[PathBuf], complete: bool) -> Selection {
    if changed.is_empty() {
        return all(cases, "no_changed_paths");
    }
    if !complete {
        return all(cases, "incomplete_dependency_map");
    }
    let mut ids = BTreeSet::new();
    let mut dependencies = Vec::with_capacity(cases.len());
    for (id, paths) in cases {
        if id.is_empty() || !ids.insert(id) || paths.is_empty() {
            return all(cases, "incomplete_dependency_map");
        }
        let Some(paths) = paths
            .iter()
            .map(|p| normalize(Path::new(p)))
            .collect::<Option<BTreeSet<_>>>()
        else {
            return all(cases, "invalid_dependency_path");
        };
        dependencies.push(paths);
    }
    let Some(changed) = changed
        .iter()
        .map(|p| normalize(p))
        .collect::<Option<BTreeSet<_>>>()
    else {
        return all(cases, "invalid_changed_path");
    };
    if changed.iter().any(|p| shared(p)) {
        return all(cases, "shared_dependency_changed");
    }
    if changed
        .iter()
        .any(|p| !dependencies.iter().any(|deps| deps.contains(p)))
    {
        return all(cases, "unmapped_changed_path");
    }
    let selected = cases
        .iter()
        .zip(dependencies)
        .filter(|(_, deps)| !deps.is_disjoint(&changed))
        .map(|((id, _), _)| id.clone())
        .collect();
    Selection {
        strategy: "changed".into(),
        reason: "complete_dependency_map".into(),
        selected,
    }
}

/// Files removed since a dependency map was registered may affect imports and
/// generated routing. Missing, unreadable or symlinked paths therefore cause a
/// full fallback. Paths are relative to the current workspace directory.
pub fn select_existing(
    cases: &[(String, Vec<String>)],
    changed: &[PathBuf],
    complete: bool,
) -> Selection {
    for path in changed {
        let Some(path) = normalize(path) else {
            return all(cases, "invalid_changed_path");
        };
        let mut cursor = PathBuf::new();
        let mut components = path.split('/').peekable();
        while let Some(component) = components.next() {
            cursor.push(component);
            let valid = std::fs::symlink_metadata(&cursor).is_ok_and(|metadata| {
                if components.peek().is_some() {
                    metadata.is_dir()
                } else {
                    metadata.is_file()
                }
            });
            if !valid {
                return all(cases, "missing_or_non_regular_changed_path");
            }
        }
        if std::fs::File::open(cursor).is_err() {
            return all(cases, "unreadable_changed_path");
        }
    }
    select(cases, changed, complete)
}

fn normalize(path: &Path) -> Option<String> {
    let text = path.to_str()?.replace('\\', "/");
    if text.is_empty()
        || text.starts_with('/')
        || text.bytes().any(|b| b.is_ascii_control())
        || text.contains(':')
    {
        return None;
    }
    let mut parts = Vec::new();
    for part in text.split('/') {
        match part {
            "." => {}
            "" | ".." => return None,
            part if part.contains('*') || part.contains('?') => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn shared(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        "Cargo.toml"
            | "Cargo.lock"
            | "AGENTS.md"
            | "build.rs"
            | "rust-toolchain"
            | "rust-toolchain.toml"
            | "main.rs"
            | "lib.rs"
            | "mod.rs"
    ) || path.starts_with(".cargo/")
        || path.starts_with(".github/")
        || [
            "crates/apikit/",
            "crates/apikit-core/",
            "crates/apikit-cli/",
            "crates/apikit-macros/",
        ]
        .iter()
        .any(|prefix| path.starts_with(prefix))
        || path.split('/').any(|part| {
            matches!(
                part,
                "middleware"
                    | "resources"
                    | "policies"
                    | "config"
                    | "auth"
                    | ".cargo"
                    | ".github"
                    | "migrations"
            )
        })
        || matches!(
            name,
            "middleware.rs"
                | "resources.rs"
                | "policy.rs"
                | "policies.rs"
                | "config.rs"
                | "auth.rs"
                | ".env"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cases() -> Vec<(String, Vec<String>)> {
        vec![
            (
                "product-read".into(),
                vec!["src/products.rs".into(), "fixtures/products.json".into()],
            ),
            ("user-read".into(), vec!["src/users.rs".into()]),
            ("product-write".into(), vec!["src/products.rs".into()]),
        ]
    }

    #[test]
    fn selects_every_case_affected_by_a_known_file_in_registry_order() {
        let choice = select(&cases(), &["src/products.rs".into()], true);
        assert_eq!(choice.strategy, "changed");
        assert_eq!(choice.selected, ["product-read", "product-write"]);
    }

    #[test]
    fn unknown_file_in_a_mixed_change_forces_full_coverage() {
        let choice = select(
            &cases(),
            &["src/products.rs".into(), "src/shared.rs".into()],
            true,
        );
        assert_eq!(choice.reason, "unmapped_changed_path");
        assert_eq!(choice.selected.len(), 3);
    }

    #[test]
    fn complete_is_an_explicit_opt_in_and_every_case_must_be_mapped() {
        assert_eq!(
            select(&cases(), &["src/products.rs".into()], false).reason,
            "incomplete_dependency_map"
        );
        let mut incomplete = cases();
        incomplete[1].1.clear();
        assert_eq!(
            select(&incomplete, &["src/products.rs".into()], true).strategy,
            "all"
        );
    }

    #[test]
    fn shared_changes_never_narrow_even_when_mapped() {
        for path in [
            "Cargo.toml",
            "crates/apikit/src/app.rs",
            "crates/apikit-macros/src/lib.rs",
            "src/auth.rs",
            "src/main.rs",
            ".cargo/config.toml",
            "examples/demo/.cargo/config.toml",
            "migrations/0001_items.sql",
            ".env",
        ] {
            let mut inventory = cases();
            inventory[0].1.push(path.into());
            assert_eq!(
                select(&inventory, &[path.into()], true).reason,
                "shared_dependency_changed"
            );
        }
    }

    #[test]
    fn normalizes_portable_relative_paths_and_deduplicates_changes() {
        let choice = select(
            &cases(),
            &[r".\src\products.rs".into(), "src/products.rs".into()],
            true,
        );
        assert_eq!(choice.selected, ["product-read", "product-write"]);
    }

    #[test]
    fn ambiguous_paths_and_globs_fall_back() {
        for path in [
            "/src/products.rs",
            "../src/products.rs",
            "src/../products.rs",
            r"C:\src\products.rs",
            "src//products.rs",
            "src/*.rs",
            "",
        ] {
            assert_eq!(
                select(&cases(), &[path.into()], true).reason,
                "invalid_changed_path"
            );
        }
        let mut inventory = cases();
        inventory[0].1 = vec!["src/**".into()];
        assert_eq!(
            select(&inventory, &["src/users.rs".into()], true).reason,
            "invalid_dependency_path"
        );
    }

    #[test]
    fn empty_change_and_deleted_file_do_not_mean_zero_tests_passed() {
        assert_eq!(select(&cases(), &[], true).selected.len(), 3);
        assert_eq!(
            select_existing(
                &cases(),
                &["apikit-test-file-that-does-not-exist.rs".into()],
                true
            )
            .reason,
            "missing_or_non_regular_changed_path"
        );
    }
}
