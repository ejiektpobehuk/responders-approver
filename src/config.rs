use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashSet;
use std::env;

#[derive(Clone, Debug)]
pub enum ProjectScope {
    Allowlist(HashSet<String>),
    Denylist(HashSet<String>),
}

#[derive(Clone, Debug)]
pub struct Config {
    pub gitlab_url: String,
    pub gitlab_token: String,
    pub gitlab_webhook_secret: String,
    pub jira_url: String,
    pub jira_email: String,
    pub jira_api_token: String,
    pub incident_issue_type: String,
    pub incident_active_statuses: HashSet<String>,
    pub gitlab_group: String,
    pub project_scope: ProjectScope,
    pub log_level: String,
    pub bind: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let gitlab_url = required("GITLAB_URL")?;
        let gitlab_token = required("GITLAB_TOKEN")?;
        let gitlab_webhook_secret = required("GITLAB_WEBHOOK_SECRET")?;
        let jira_url = required("JIRA_URL")?;
        let jira_email = required("JIRA_EMAIL")?;
        let jira_api_token = required("JIRA_API_TOKEN")?;
        let gitlab_group = required("GITLAB_GROUP")?;

        let incident_issue_type = optional("INCIDENT_ISSUE_TYPE", "Incident");
        let incident_active_statuses =
            parse_csv(&optional("INCIDENT_ACTIVE_STATUSES", "In Progress"));
        if incident_active_statuses.is_empty() {
            bail!("INCIDENT_ACTIVE_STATUSES is empty");
        }

        let mode = optional("PROJECT_SCOPE_MODE", "allowlist");
        let project_scope = match mode.as_str() {
            "allowlist" => {
                let raw = required("PROJECT_ALLOWLIST")
                    .context("PROJECT_ALLOWLIST is required when PROJECT_SCOPE_MODE=allowlist")?;
                let set = parse_csv(&raw);
                if set.is_empty() {
                    bail!("PROJECT_ALLOWLIST is empty");
                }
                ProjectScope::Allowlist(set)
            }
            "denylist" => {
                let raw = env::var("PROJECT_DENYLIST").unwrap_or_default();
                ProjectScope::Denylist(parse_csv(&raw))
            }
            other => return Err(anyhow!("invalid PROJECT_SCOPE_MODE: {other}")),
        };

        Ok(Self {
            gitlab_url,
            gitlab_token,
            gitlab_webhook_secret,
            jira_url,
            jira_email,
            jira_api_token,
            incident_issue_type,
            incident_active_statuses,
            gitlab_group,
            project_scope,
            log_level: optional("LOG_LEVEL", "info"),
            bind: optional("BIND", "0.0.0.0:8080"),
        })
    }
}

fn required(key: &str) -> Result<String> {
    let value = env::var(key).map_err(|_| anyhow!("missing env var: {key}"))?;
    if value.trim().is_empty() {
        bail!("env var {key} is empty");
    }
    Ok(value)
}

fn optional(key: &str, default: &str) -> String {
    env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn parse_csv(raw: &str) -> HashSet<String> {
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}
