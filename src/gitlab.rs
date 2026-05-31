use anyhow::{Context, Result, anyhow, bail};
use reqwest::{Client as Http, StatusCode, header};
use serde::Deserialize;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApproveOutcome {
    Approved,
    Gone,
    NotApprovable,
}

pub trait GitlabApi {
    fn current_user_id(&self) -> impl Future<Output = Result<i64>> + Send;
    fn mr_author_email(
        &self,
        project_id: i64,
        iid: i64,
    ) -> impl Future<Output = Result<Option<String>>> + Send;
    fn approvers(
        &self,
        project_id: i64,
        iid: i64,
    ) -> impl Future<Output = Result<Option<Vec<i64>>>> + Send;
    fn approve(
        &self,
        project_id: i64,
        iid: i64,
    ) -> impl Future<Output = Result<ApproveOutcome>> + Send;
}

#[derive(Clone)]
pub struct Client {
    http: Http,
    base: String,
    user_id: Arc<OnceLock<i64>>,
}

#[derive(Debug, Deserialize)]
struct MergeRequest {
    author: Author,
}

#[derive(Debug, Deserialize)]
struct Author {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    public_email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApprovalsBody {
    approved_by: Vec<ApprovedByEntry>,
}

#[derive(Debug, Deserialize)]
struct ApprovedByEntry {
    user: ApprovedUser,
}

#[derive(Debug, Deserialize)]
struct ApprovedUser {
    id: i64,
}

#[derive(Debug, Deserialize)]
struct Me {
    id: i64,
}

impl Client {
    pub fn new(base: &str, token: &str) -> Result<Self> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            "PRIVATE-TOKEN",
            header::HeaderValue::from_str(token).context("invalid GITLAB_TOKEN")?,
        );
        let http = Http::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            user_id: Arc::new(OnceLock::new()),
        })
    }
}

impl GitlabApi for Client {
    async fn current_user_id(&self) -> Result<i64> {
        if let Some(id) = self.user_id.get() {
            return Ok(*id);
        }
        let url = format!("{}/api/v4/user", self.base);
        let me: Me = self
            .http
            .get(&url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let _ = self.user_id.set(me.id);
        Ok(me.id)
    }

    async fn mr_author_email(&self, project_id: i64, iid: i64) -> Result<Option<String>> {
        let url = format!(
            "{}/api/v4/projects/{}/merge_requests/{}",
            self.base, project_id, iid
        );
        let res = self.http.get(&url).send().await?;
        match res.status() {
            StatusCode::OK => {
                let mr: MergeRequest = res.json().await.context("decode MR")?;
                Ok(mr.author.email.or(mr.author.public_email))
            }
            StatusCode::NOT_FOUND | StatusCode::GONE => {
                tracing::warn!(project_id, iid, status = %res.status(), "MR not found when fetching author");
                Ok(None)
            }
            status => {
                let body = res.text().await.unwrap_or_default();
                bail!("GET MR {project_id}/{iid} returned {status}: {body}")
            }
        }
    }

    async fn approvers(&self, project_id: i64, iid: i64) -> Result<Option<Vec<i64>>> {
        let url = format!(
            "{}/api/v4/projects/{}/merge_requests/{}/approvals",
            self.base, project_id, iid
        );
        let res = self.http.get(&url).send().await?;
        match res.status() {
            StatusCode::OK => {
                let body: ApprovalsBody = res.json().await.context("decode approvals")?;
                Ok(Some(body.approved_by.into_iter().map(|e| e.user.id).collect()))
            }
            StatusCode::NOT_FOUND | StatusCode::GONE => {
                tracing::warn!(project_id, iid, status = %res.status(), "MR not found when fetching approvers");
                Ok(None)
            }
            status => {
                let body = res.text().await.unwrap_or_default();
                bail!("GET approvals {project_id}/{iid} returned {status}: {body}")
            }
        }
    }

    async fn approve(&self, project_id: i64, iid: i64) -> Result<ApproveOutcome> {
        let url = format!(
            "{}/api/v4/projects/{}/merge_requests/{}/approve",
            self.base, project_id, iid
        );
        let res = self.http.post(&url).send().await?;
        let status = res.status();
        match status {
            StatusCode::OK | StatusCode::CREATED => Ok(ApproveOutcome::Approved),
            StatusCode::NOT_FOUND | StatusCode::GONE => {
                tracing::warn!(project_id, iid, %status, "approve: MR gone");
                Ok(ApproveOutcome::Gone)
            }
            StatusCode::UNPROCESSABLE_ENTITY => {
                let body = res.text().await.unwrap_or_default();
                tracing::warn!(project_id, iid, %status, body = %body, "approve: not approvable");
                Ok(ApproveOutcome::NotApprovable)
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(anyhow!(
                "approve forbidden ({status}) — bot lacks permission"
            )),
            _ => {
                let body = res.text().await.unwrap_or_default();
                Err(anyhow!("approve failed ({status}): {body}"))
            }
        }
    }
}
