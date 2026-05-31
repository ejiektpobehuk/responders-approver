use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde::Deserialize;
use subtle::ConstantTimeEq;

use crate::{AppState, evaluator};

#[derive(Debug, Deserialize)]
pub struct WebhookPayload {
    pub object_kind: String,
    pub project: Project,
    pub object_attributes: ObjectAttributes,
}

#[derive(Debug, Deserialize)]
pub struct Project {
    pub id: i64,
    pub path_with_namespace: String,
}

#[derive(Debug, Deserialize)]
pub struct ObjectAttributes {
    pub iid: i64,
    #[serde(default)]
    pub action: Option<String>,
    pub state: String,
    pub title: String,
    pub author_id: i64,
    #[serde(default)]
    pub url: Option<String>,
}

pub async fn handle(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let provided = headers
        .get("X-Gitlab-Token")
        .map(|v| v.as_bytes())
        .unwrap_or(b"");
    let expected = state.config.gitlab_webhook_secret.as_bytes();
    if !bool::from(provided.ct_eq(expected)) {
        tracing::warn!("webhook token mismatch");
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }

    let payload: WebhookPayload = match serde_json::from_str(&body) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "invalid webhook json");
            return (StatusCode::BAD_REQUEST, "bad request").into_response();
        }
    };

    if payload.object_kind != "merge_request" {
        return (StatusCode::OK, "ignored").into_response();
    }

    let action = payload.object_attributes.action.as_deref().unwrap_or("");
    if !matches!(action, "open" | "update" | "reopen") {
        return (StatusCode::OK, "ignored").into_response();
    }

    let group_prefix = format!("{}/", state.config.gitlab_group);
    if !payload
        .project
        .path_with_namespace
        .starts_with(&group_prefix)
    {
        tracing::warn!(
            group = %state.config.gitlab_group,
            project = %payload.project.path_with_namespace,
            "ignoring event from project outside configured group"
        );
        return (StatusCode::OK, "ignored").into_response();
    }

    match evaluator::evaluate_and_act(&state.config, &state.gitlab, &state.jira, &payload).await {
        Ok(()) => (StatusCode::OK, "ok").into_response(),
        Err(e) => {
            tracing::error!(error = format!("{e:#}"), "evaluation failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "error").into_response()
        }
    }
}
