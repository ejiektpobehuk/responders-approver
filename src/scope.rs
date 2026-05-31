use crate::config::ProjectScope;

pub fn project_allowed(scope: &ProjectScope, project_id: i64, project_path: &str) -> bool {
    let id_str = project_id.to_string();
    let matches = |set: &std::collections::HashSet<String>| {
        set.contains(&id_str) || set.contains(project_path)
    };
    match scope {
        ProjectScope::Allowlist(set) => matches(set),
        ProjectScope::Denylist(set) => !matches(set),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn set<const N: usize>(items: [&str; N]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn allowlist_matches_path() {
        let scope = ProjectScope::Allowlist(set(["company/team/repo"]));
        assert!(project_allowed(&scope, 1, "company/team/repo"));
        assert!(!project_allowed(&scope, 1, "company/other/repo"));
    }

    #[test]
    fn allowlist_matches_numeric_id() {
        let scope = ProjectScope::Allowlist(set(["42"]));
        assert!(project_allowed(&scope, 42, "anything/here"));
        assert!(!project_allowed(&scope, 43, "anything/here"));
    }

    #[test]
    fn denylist_inverts() {
        let scope = ProjectScope::Denylist(set(["company/skip"]));
        assert!(!project_allowed(&scope, 1, "company/skip"));
        assert!(project_allowed(&scope, 1, "company/other"));
    }

    #[test]
    fn empty_denylist_allows_everything() {
        let scope = ProjectScope::Denylist(HashSet::new());
        assert!(project_allowed(&scope, 1, "anything/here"));
    }
}
