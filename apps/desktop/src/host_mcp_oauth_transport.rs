//! Resource-bound MCP requests using the credential owner's current OAuth grant.

use super::{
    oauth::{AuthorizationIssue, Binding, Manager},
    oauth_protocol,
};
use reqwest::{
    header::{HeaderName, HeaderValue},
    Url,
};
use rmcp::{
    model::ClientJsonRpcMessage,
    transport::{
        auth::{AuthError, WWWAuthenticateParams},
        common::client_side_sse::BoxedSseResponse,
        streamable_http_client::{
            StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
            StreamableHttpResponseLimits,
        },
    },
};
use std::{collections::HashMap, future::Future, sync::Arc};
use uuid::Uuid;

type Error = StreamableHttpError<reqwest::Error>;

/// The supplied HTTP client must disable redirects so bearer credentials stay on the bound resource.
#[derive(Clone)]
pub(super) struct Client {
    http: reqwest::Client,
    oauth: Arc<Manager>,
    binding: Binding,
    generation: Uuid,
}

impl Client {
    pub fn new(
        http: reqwest::Client,
        oauth: Arc<Manager>,
        binding: Binding,
        generation: Uuid,
    ) -> Self {
        Self {
            http,
            oauth,
            binding,
            generation,
        }
    }

    async fn call<T, F, Fut>(&self, uri: &str, call: F) -> Result<T, Error>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        if !same_resource(self.binding.endpoint(), uri) {
            return Err(oauth_error("oauth-resource-invalid"));
        }
        let mut token = self
            .oauth
            .token(&self.binding, self.generation)
            .await
            .map_err(oauth_error)?;
        let result = match call(token.clone()).await {
            Err(StreamableHttpError::AuthRequired(challenge)) => {
                match self
                    .oauth
                    .refresh_token(&self.binding, self.generation, &token)
                    .await
                {
                    Ok(fresh) if fresh != token => {
                        token = fresh;
                        call(token.clone()).await
                    }
                    Ok(_) | Err("oauth-authorization-required") => {
                        Err(StreamableHttpError::AuthRequired(challenge))
                    }
                    Err(error) => Err(oauth_error(error)),
                }
            }
            result => result,
        };
        let issue = match &result {
            Err(StreamableHttpError::AuthRequired(_)) => Some(AuthorizationIssue::Rejected),
            Err(StreamableHttpError::InsufficientScope(refusal)) => {
                scope_issue(&refusal.www_authenticate_header, uri)
            }
            _ => None,
        };
        if let Some(issue) = issue {
            self.oauth
                .observe_issue(&self.binding, self.generation, &token, issue)
                .await;
        }
        result
    }
}

fn scope_issue(challenge: &str, uri: &str) -> Option<AuthorizationIssue> {
    // The HTTP SDK labels any 403 with an authentication header as a scope error.
    if challenge.len() > 32_768
        || !challenge
            .split_ascii_whitespace()
            .next()?
            .eq_ignore_ascii_case("Bearer")
    {
        return None;
    }
    let params = WWWAuthenticateParams::parse(challenge, &Url::parse(uri).ok()?);
    params.is_insufficient_scope().then(|| {
        AuthorizationIssue::Scope(
            params
                .scope
                .as_deref()
                .and_then(oauth_protocol::parse_scopes)
                .unwrap_or_default(),
        )
    })
}

fn same_resource(expected: &str, actual: &str) -> bool {
    match (Url::parse(expected), Url::parse(actual)) {
        (Ok(expected), Ok(actual)) => {
            actual.username().is_empty()
                && actual.password().is_none()
                && actual.fragment().is_none()
                && expected == actual
        }
        _ => false,
    }
}

fn oauth_error(error: &'static str) -> Error {
    StreamableHttpError::Auth(match error {
        "oauth-authorization-required" => AuthError::AuthorizationRequired,
        error => AuthError::OAuthError(error.into()),
    })
}

impl StreamableHttpClient for Client {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, Error> {
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            StreamableHttpResponseLimits::default(),
        )
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, Error> {
        let mut limits = StreamableHttpResponseLimits::default();
        limits.max_sse_event_size = max_sse_event_size;
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            limits,
        )
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, Error> {
        self.call(&uri, |token| {
            self.http.post_message_with_response_limits(
                uri.clone(),
                message.clone(),
                session_id.clone(),
                Some(token),
                custom_headers.clone(),
                limits,
            )
        })
        .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxedSseResponse, Error> {
        self.get_stream_with_max_sse_event_size(
            uri,
            session_id,
            last_event_id,
            auth_header,
            custom_headers,
            StreamableHttpResponseLimits::default().max_sse_event_size,
        )
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<BoxedSseResponse, Error> {
        self.call(&uri, |token| {
            self.http.get_stream_with_max_sse_event_size(
                uri.clone(),
                session_id.clone(),
                last_event_id.clone(),
                Some(token),
                custom_headers.clone(),
                max_sse_event_size,
            )
        })
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), Error> {
        self.call(&uri, |token| {
            self.http.delete_session(
                uri.clone(),
                session_id.clone(),
                Some(token),
                custom_headers.clone(),
            )
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_destination_includes_resource_path_and_query() {
        assert!(same_resource(
            "https://example.org:443/mcp?a=1",
            "https://example.org/mcp?a=1"
        ));
        for uri in [
            "https://other.example/mcp?a=1",
            "http://example.org/mcp?a=1",
            "https://example.org/other?a=1",
            "https://example.org/mcp?a=2",
            "https://example.org/mcp?a=1#fragment",
            "https://user:secret@example.org/mcp?a=1",
        ] {
            assert!(!same_resource("https://example.org/mcp?a=1", uri));
        }
    }

    #[test]
    fn only_bearer_scope_refusals_propose_validated_scopes() {
        let resource = "https://example.org/mcp";
        assert!(
            matches!(scope_issue(r#"Bearer error="insufficient_scope", scope="read write read", resource_metadata="https://unrelated.example/""#, resource),
            Some(AuthorizationIssue::Scope(scopes)) if scopes == ["read", "write"])
        );
        assert!(
            matches!(scope_issue(r#"Bearer error="insufficient_scope", scope="read  write""#, resource),
            Some(AuthorizationIssue::Scope(scopes)) if scopes.is_empty())
        );
        for unrelated in [
            r#"Basic error="insufficient_scope", scope="write""#,
            r#"Bearer error="access_denied", scope="write""#,
            r#"Bearer scope="write""#,
        ] {
            assert!(scope_issue(unrelated, resource).is_none());
        }
    }
}
