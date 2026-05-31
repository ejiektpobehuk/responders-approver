use anyhow::{Context, Result};
use regex::Regex;
use std::sync::LazyLock;

use crate::{
    config::Config,
    gitlab::{ApproveOutcome, GitlabApi},
    jira::JiraApi,
    scope,
    webhook::WebhookPayload,
};

static ISSUE_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Z][A-Z0-9]+-\d+").expect("issue key regex is valid"));

pub async fn evaluate_and_act<G, J>(
    config: &Config,
    gitlab: &G,
    jira: &J,
    payload: &WebhookPayload,
) -> Result<()>
where
    G: GitlabApi,
    J: JiraApi,
{
    let project_id = payload.project.id;
    let project_path = payload.project.path_with_namespace.as_str();
    let iid = payload.object_attributes.iid;
    let mr_url = payload.object_attributes.url.as_deref().unwrap_or("");

    if !scope::project_allowed(&config.project_scope, project_id, project_path) {
        tracing::info!(mr = %mr_url, project = %project_path, action = "skipped", reason = "project_out_of_scope");
        return Ok(());
    }

    if payload.object_attributes.state != "opened" {
        tracing::info!(mr = %mr_url, state = %payload.object_attributes.state, action = "skipped", reason = "mr_not_open");
        return Ok(());
    }

    let issue_key = if let Some(m) = ISSUE_KEY.find(&payload.object_attributes.title) {
        m.as_str().to_string()
    } else {
        tracing::info!(mr = %mr_url, action = "skipped", reason = "no_issue_key");
        return Ok(());
    };

    let Some(issue) = jira
        .get_issue(&issue_key)
        .await
        .with_context(|| format!("jira: fetch issue {issue_key}"))?
    else {
        tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "jira_issue_not_found");
        return Ok(());
    };

    if issue.issuetype.name != config.incident_issue_type {
        tracing::info!(mr = %mr_url, key = %issue_key, issuetype = %issue.issuetype.name, action = "skipped", reason = "not_incident");
        return Ok(());
    }

    if !config
        .incident_active_statuses
        .contains(&issue.status.name)
    {
        tracing::info!(mr = %mr_url, key = %issue_key, status = %issue.status.name, action = "skipped", reason = "status_not_active");
        return Ok(());
    }

    let assignee_email = if let Some(e) = issue
        .assignee
        .as_ref()
        .and_then(|a| a.email_address.as_deref())
    {
        e.to_string()
    } else {
        tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "jira_assignee_missing");
        return Ok(());
    };

    let bot_user_id = gitlab
        .current_user_id()
        .await
        .context("gitlab: fetch bot user id")?;
    if payload.object_attributes.author_id == bot_user_id {
        tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "bot_is_author");
        return Ok(());
    }

    let Some(author_email) = gitlab
        .mr_author_email(project_id, iid)
        .await
        .with_context(|| format!("gitlab: fetch MR author email for {project_id}/{iid}"))?
    else {
        tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "gitlab_author_email_unavailable");
        return Ok(());
    };

    if !author_email.eq_ignore_ascii_case(&assignee_email) {
        tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "author_assignee_mismatch");
        return Ok(());
    }

    let Some(approvers) = gitlab
        .approvers(project_id, iid)
        .await
        .with_context(|| format!("gitlab: fetch approvers for {project_id}/{iid}"))?
    else {
        tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "mr_gone_at_approvers_check");
        return Ok(());
    };
    if approvers.contains(&bot_user_id) {
        tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "already_approved");
        return Ok(());
    }

    let outcome = gitlab
        .approve(project_id, iid)
        .await
        .with_context(|| format!("gitlab: approve {project_id}/{iid}"))?;
    match outcome {
        ApproveOutcome::Approved => {
            tracing::info!(mr = %mr_url, key = %issue_key, action = "approved");
        }
        ApproveOutcome::Gone => {
            tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "mr_gone_at_approve");
        }
        ApproveOutcome::NotApprovable => {
            tracing::info!(mr = %mr_url, key = %issue_key, action = "skipped", reason = "mr_not_approvable");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProjectScope;
    use crate::jira::{Assignee, IssueFields, NamedRef};
    use crate::webhook::{ObjectAttributes, Project, WebhookPayload};
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicU32, Ordering};

    const BOT_ID: i64 = 1000;
    const AUTHOR_ID: i64 = 2000;
    const EMAIL: &str = "alice@example.com";

    struct MockGitlab {
        bot_id: i64,
        mr_email: Option<String>,
        approvers: Option<Vec<i64>>,
        approve_outcome: ApproveOutcome,
        approve_calls: AtomicU32,
    }

    impl MockGitlab {
        fn approve_calls(&self) -> u32 {
            self.approve_calls.load(Ordering::SeqCst)
        }
    }

    impl GitlabApi for MockGitlab {
        async fn current_user_id(&self) -> Result<i64> {
            Ok(self.bot_id)
        }
        async fn mr_author_email(&self, _: i64, _: i64) -> Result<Option<String>> {
            Ok(self.mr_email.clone())
        }
        async fn approvers(&self, _: i64, _: i64) -> Result<Option<Vec<i64>>> {
            Ok(self.approvers.clone())
        }
        async fn approve(&self, _: i64, _: i64) -> Result<ApproveOutcome> {
            self.approve_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.approve_outcome.clone())
        }
    }

    struct MockJira {
        issuetype: Option<String>,
        status: String,
        assignee_email: Option<String>,
    }

    impl JiraApi for MockJira {
        async fn get_issue(&self, _: &str) -> Result<Option<IssueFields>> {
            Ok(self.issuetype.as_ref().map(|t| IssueFields {
                issuetype: NamedRef { name: t.clone() },
                status: NamedRef {
                    name: self.status.clone(),
                },
                assignee: self.assignee_email.as_ref().map(|e| Assignee {
                    email_address: Some(e.clone()),
                }),
            }))
        }
    }

    fn config() -> Config {
        Config {
            gitlab_url: String::new(),
            gitlab_token: String::new(),
            gitlab_webhook_secret: String::new(),
            jira_url: String::new(),
            jira_email: String::new(),
            jira_api_token: String::new(),
            incident_issue_type: "Incident".into(),
            incident_active_statuses: HashSet::from(["In Progress".into()]),
            gitlab_group: "company".into(),
            project_scope: ProjectScope::Allowlist(HashSet::from(["company/team/repo".into()])),
            log_level: "info".into(),
            bind: "0.0.0.0:8080".into(),
        }
    }

    fn payload(title: &str) -> WebhookPayload {
        WebhookPayload {
            object_kind: "merge_request".into(),
            project: Project {
                id: 1,
                path_with_namespace: "company/team/repo".into(),
            },
            object_attributes: ObjectAttributes {
                iid: 42,
                action: Some("open".into()),
                state: "opened".into(),
                title: title.into(),
                author_id: AUTHOR_ID,
                url: Some("http://example/mr/42".into()),
            },
        }
    }

    fn gitlab_default() -> MockGitlab {
        MockGitlab {
            bot_id: BOT_ID,
            mr_email: Some(EMAIL.into()),
            approvers: Some(vec![]),
            approve_outcome: ApproveOutcome::Approved,
            approve_calls: AtomicU32::new(0),
        }
    }

    fn jira_active_incident() -> MockJira {
        MockJira {
            issuetype: Some("Incident".into()),
            status: "In Progress".into(),
            assignee_email: Some(EMAIL.into()),
        }
    }

    #[tokio::test]
    async fn happy_path_approves_once() {
        let gl = gitlab_default();
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-123 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 1);
    }

    #[tokio::test]
    async fn skips_when_no_issue_key() {
        let gl = gitlab_default();
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("typo fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn skips_when_jira_missing() {
        let gl = gitlab_default();
        let jr = MockJira {
            issuetype: None,
            status: String::new(),
            assignee_email: None,
        };
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn skips_when_not_incident() {
        let gl = gitlab_default();
        let jr = MockJira {
            issuetype: Some("Task".into()),
            status: "In Progress".into(),
            assignee_email: Some(EMAIL.into()),
        };
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn skips_when_status_not_active() {
        let gl = gitlab_default();
        let jr = MockJira {
            issuetype: Some("Incident".into()),
            status: "Resolved".into(),
            assignee_email: Some(EMAIL.into()),
        };
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn skips_when_author_email_differs() {
        let gl = MockGitlab {
            mr_email: Some("bob@example.com".into()),
            ..gitlab_default()
        };
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn email_match_is_case_insensitive() {
        let gl = MockGitlab {
            mr_email: Some("ALICE@example.com".into()),
            ..gitlab_default()
        };
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 1);
    }

    #[tokio::test]
    async fn skips_when_bot_is_author() {
        let gl = MockGitlab {
            ..gitlab_default()
        };
        let jr = jira_active_incident();
        let mut p = payload("ABC-1 fix");
        p.object_attributes.author_id = BOT_ID;
        evaluate_and_act(&config(), &gl, &jr, &p).await.unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn skips_when_already_approved() {
        let gl = MockGitlab {
            approvers: Some(vec![BOT_ID]),
            ..gitlab_default()
        };
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn skips_when_mr_not_open() {
        let gl = gitlab_default();
        let jr = jira_active_incident();
        let mut p = payload("ABC-1 fix");
        p.object_attributes.state = "merged".into();
        evaluate_and_act(&config(), &gl, &jr, &p).await.unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn skips_when_project_out_of_scope() {
        let gl = gitlab_default();
        let jr = jira_active_incident();
        let mut p = payload("ABC-1 fix");
        p.project.path_with_namespace = "company/other/repo".into();
        p.project.id = 999;
        evaluate_and_act(&config(), &gl, &jr, &p).await.unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn picks_first_issue_key_when_multiple() {
        let gl = gitlab_default();
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 follow-up to XYZ-99"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 1);
    }

    #[tokio::test]
    async fn skips_when_mr_gone_at_approvers_check() {
        let gl = MockGitlab {
            approvers: None,
            ..gitlab_default()
        };
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 0);
    }

    #[tokio::test]
    async fn skips_when_approve_returns_gone() {
        let gl = MockGitlab {
            approve_outcome: ApproveOutcome::Gone,
            ..gitlab_default()
        };
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 1);
    }

    #[tokio::test]
    async fn skips_when_approve_returns_not_approvable() {
        let gl = MockGitlab {
            approve_outcome: ApproveOutcome::NotApprovable,
            ..gitlab_default()
        };
        let jr = jira_active_incident();
        evaluate_and_act(&config(), &gl, &jr, &payload("ABC-1 fix"))
            .await
            .unwrap();
        assert_eq!(gl.approve_calls(), 1);
    }
}
