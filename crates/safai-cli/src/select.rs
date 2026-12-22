//! Resolve delete targets from a scan session by id list or selectors.

use safai_rules::{Category, CleanupItem, SafetyTier};

use crate::session::ScanSession;
use crate::CliError;

/// Resolve item ids from an explicit `--ids` list and/or `--rule` / `--category` / `--tier`.
///
/// - If `ids` is non-empty, those ids are used (selectors ignored for the set).
/// - Otherwise at least one selector is required; items matching **all** provided
///   selector kinds are kept (AND across kinds, OR within a kind).
pub fn resolve_ids(
    session: &ScanSession,
    ids: &[String],
    rules: &[String],
    categories: &[String],
    tiers: &[String],
) -> Result<Vec<String>, CliError> {
    if !ids.is_empty() {
        return Ok(ids.to_vec());
    }

    if rules.is_empty() && categories.is_empty() && tiers.is_empty() {
        return Err(CliError::new(
            "missing_selection",
            "pass --ids, or a selector such as --rule node-modules,git-worktree (optional --category / --tier)",
            2,
        ));
    }

    let rule_set: Vec<String> = rules
        .iter()
        .map(|r| r.trim().to_ascii_lowercase())
        .filter(|r| !r.is_empty())
        .collect();
    let cats = parse_categories(categories)?;
    let tier_set = parse_tiers(tiers)?;
    // `--rule "$UNSET"` must not turn into "everything".
    for (flag, given, kept) in [
        ("--rule", rules.len(), rule_set.len()),
        ("--category", categories.len(), cats.len()),
        ("--tier", tiers.len(), tier_set.len()),
    ] {
        if given > 0 && kept == 0 {
            return Err(CliError::new(
                "empty_selector",
                format!("{flag} was given without a value"),
                2,
            ));
        }
    }

    let mut matched: Vec<String> = session
        .items
        .values()
        .filter(|item| item_matches(item, &rule_set, &cats, &tier_set))
        .map(|item| item.id.clone())
        .collect();
    matched.sort();
    matched.dedup();

    if matched.is_empty() {
        return Err(CliError::new(
            "no_matches",
            "no scan items matched the given selectors — run `safai scan` again or widen --rule/--category/--tier",
            2,
        ));
    }

    Ok(matched)
}

fn item_matches(
    item: &CleanupItem,
    rules: &[String],
    cats: &[Category],
    tiers: &[SafetyTier],
) -> bool {
    if !rules.is_empty() {
        let rid = item.rule_id.to_ascii_lowercase();
        if !rules.iter().any(|r| r == &rid) {
            return false;
        }
    }
    if !cats.is_empty() && !cats.contains(&item.category) {
        return false;
    }
    if !tiers.is_empty() && !tiers.contains(&item.tier) {
        return false;
    }
    true
}

fn parse_categories(raw: &[String]) -> Result<Vec<Category>, CliError> {
    let mut out = Vec::new();
    for s in raw {
        let key = s.trim().to_ascii_lowercase().replace(['_', '-'], "");
        if key.is_empty() {
            continue;
        }
        let cat = match key.as_str() {
            "packagecache" => Category::PackageCache,
            "editorstorage" => Category::EditorStorage,
            "buildartifact" | "buildartifacts" => Category::BuildArtifact,
            "temp" => Category::Temp,
            "model" | "models" => Category::Model,
            "browser" => Category::Browser,
            "worktree" | "worktrees" => Category::Worktree,
            "other" => Category::Other,
            _ => {
                return Err(CliError::new(
                    "bad_category",
                    format!(
                        "unknown category '{s}' (try worktree, buildArtifact, packageCache, editorStorage, temp, model, browser, other)"
                    ),
                    2,
                ));
            }
        };
        if !out.contains(&cat) {
            out.push(cat);
        }
    }
    Ok(out)
}

fn parse_tiers(raw: &[String]) -> Result<Vec<SafetyTier>, CliError> {
    let mut out = Vec::new();
    for s in raw {
        let key = s.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let tier = match key.as_str() {
            "safe" => SafetyTier::Safe,
            "review" => SafetyTier::Review,
            "caution" => SafetyTier::Caution,
            _ => {
                return Err(CliError::new(
                    "bad_tier",
                    format!("unknown tier '{s}' (try safe, review, caution)"),
                    2,
                ));
            }
        };
        if !out.contains(&tier) {
            out.push(tier);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use safai_rules::{Category, CleanupItem, SafetyTier, ScanReport};
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn item(id: &str, rule: &str, cat: Category, tier: SafetyTier) -> CleanupItem {
        CleanupItem {
            id: id.to_string(),
            rule_id: rule.to_string(),
            label: id.to_string(),
            category: cat,
            tier,
            path: format!("C:/tmp/{id}"),
            size_bytes: 1,
            regenerates: true,
            last_modified_secs: None,
            note: String::new(),
            selected_by_default: true,
            dev: None,
            git: None,
        }
    }

    fn session_with(items: Vec<CleanupItem>) -> ScanSession {
        let mut map = HashMap::new();
        for it in items {
            map.insert(it.id.clone(), it);
        }
        ScanSession {
            version: 1,
            created_at_secs: 0,
            allowed_roots: vec![PathBuf::from("C:/tmp")],
            report: ScanReport::default(),
            items: map,
            pending_token: None,
            pending_ids: Vec::new(),
        }
    }

    #[test]
    fn explicit_ids_win_over_selectors() {
        let sess = session_with(vec![item(
            "a",
            "node-modules",
            Category::BuildArtifact,
            SafetyTier::Safe,
        )]);
        let ids = resolve_ids(&sess, &["a".into()], &["build-dirs".into()], &[], &[]).unwrap();
        assert_eq!(ids, vec!["a".to_string()]);
    }

    #[test]
    fn rule_selector_matches() {
        let sess = session_with(vec![
            item(
                "nm",
                "node-modules",
                Category::BuildArtifact,
                SafetyTier::Safe,
            ),
            item(
                "bd",
                "build-dirs",
                Category::BuildArtifact,
                SafetyTier::Review,
            ),
            item("uv", "uv-cache", Category::PackageCache, SafetyTier::Safe),
        ]);
        let ids = resolve_ids(
            &sess,
            &[],
            &["node-modules".into(), "build-dirs".into()],
            &[],
            &[],
        )
        .unwrap();
        assert_eq!(ids, vec!["bd".to_string(), "nm".to_string()]);
    }

    #[test]
    fn a_blank_selector_never_means_everything() {
        let sess = session_with(vec![item(
            "a",
            "node-modules",
            Category::BuildArtifact,
            SafetyTier::Safe,
        )]);
        let blank = [" ".to_string(), String::new()];
        let safe = ["safe".to_string()];
        assert!(resolve_ids(&sess, &[], &blank, &[], &[]).is_err());
        assert!(resolve_ids(&sess, &[], &[], &blank, &safe).is_err());
        assert!(resolve_ids(&sess, &[], &[], &[], &blank).is_err());
    }

    #[test]
    fn category_and_tier_and() {
        let sess = session_with(vec![
            item(
                "nm",
                "node-modules",
                Category::BuildArtifact,
                SafetyTier::Safe,
            ),
            item(
                "bd",
                "build-dirs",
                Category::BuildArtifact,
                SafetyTier::Review,
            ),
        ]);
        let ids =
            resolve_ids(&sess, &[], &[], &["buildArtifact".into()], &["safe".into()]).unwrap();
        assert_eq!(ids, vec!["nm".to_string()]);
    }
}
