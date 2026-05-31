use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose};
use reqwest::{Client as Http, StatusCode, header};
use serde::Deserialize;
use std::future::Future;
use std::time::Duration;

pub trait JiraApi {
    fn get_issue(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Option<IssueFields>>> + Send;
}

#[derive(Clone)]
pub struct Client {
    http: Http,
    base: String,
}

#[derive(Debug, Deserialize)]
struct IssueEnvelope {
    fields: IssueFields,
}

#[derive(Debug, Deserialize)]
pub struct IssueFields {
    pub issuetype: NamedRef,
    pub status: NamedRef,
    #[serde(default)]
    pub assignee: Option<Assignee>,
}

#[derive(Debug, Deserialize)]
pub struct NamedRef {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct Assignee {
    #[serde(rename = "emailAddress", default)]
    pub email_address: Option<String>,
}

impl Client {
    pub fn new(base: &str, email: &str, token: &str) -> Result<Self> {
        let credential = general_purpose::STANDARD.encode(format!("{email}:{token}"));
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            header::HeaderValue::from_str(&format!("Basic {credential}"))
                .context("invalid jira credentials")?,
        );
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json"),
        );
        let http = Http::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_string(),
        })
    }
}

impl JiraApi for Client {
    async fn get_issue(&self, key: &str) -> Result<Option<IssueFields>> {
        let url = format!(
            "{}/rest/api/3/issue/{}?fields=issuetype,status,assignee",
            self.base, key
        );
        let res = self.http.get(&url).send().await?;
        match res.status() {
            StatusCode::OK => {
                let issue: IssueEnvelope = res.json().await.context("decode jira issue")?;
                Ok(Some(issue.fields))
            }
            StatusCode::NOT_FOUND => Ok(None),
            status => {
                let body = res.text().await.unwrap_or_default();
                bail!("jira returned {status} for {key}: {body}")
            }
        }
    }
}
