//! MCP OAuth discovery and code exchange with resource-bound persisted grants.

use reqwest::{header, redirect, Url};
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationMetadata, AuthorizationRequest,
    AuthorizationSession, CredentialStore, InMemoryCredentialStore, OAuthClientConfig,
    OAuthHttpClient, OAuthHttpClientError, OAuthHttpClientFuture, OAuthHttpRedirectPolicy,
    OAuthHttpRequest, StoredCredentials,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_BODY: usize = 1024 * 1024;
const MAX_VALUE: usize = 16 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 10_000;

/// Public-client settings from the MCP server's trusted configuration.
#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ClientOptions {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default = "default_timeout_ms")]
    pub request_timeout_ms: u64,
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            client_id: None,
            scopes: Vec::new(),
            request_timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }
}

impl ClientOptions {
    pub fn valid(&self) -> bool {
        (1..=2_147_483_647).contains(&self.request_timeout_ms)
            && self
                .client_id
                .as_ref()
                .is_none_or(|id| bounded(id, 4096, false))
            && self.scopes.len() <= 64
            && self.scopes.iter().all(|scope| scope_token(scope))
    }
}

/// Parse bounded RFC 6749 scope tokens and retain their first-occurrence order.
pub(super) fn parse_scopes(value: &str) -> Option<Vec<String>> {
    let mut scopes = Vec::new();
    for (index, scope) in value.split(' ').enumerate() {
        if !scope_token(scope) || index >= 64 {
            return None;
        }
        if !scopes.iter().any(|selected| selected == scope) {
            scopes.push(scope.to_owned());
        }
    }
    Some(scopes)
}

fn scope_token(scope: &str) -> bool {
    !scope.is_empty()
        && scope.len() <= 512
        && scope.bytes().all(|byte| {
            byte == 0x21 || (0x23..=0x5b).contains(&byte) || (0x5d..=0x7e).contains(&byte)
        })
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Client {
    id: String,
    secret: Option<String>,
    redirect_uri: String,
    #[serde(default = "default_timeout_ms")]
    request_timeout_ms: u64,
}

/// Client registration may outlive its grant and a cancelled authorization attempt.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Registration {
    resource: String,
    issuer: String,
    client: Client,
    options: ClientOptions,
}

/// Private credential payload. Callers persist it through the credential owner.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Grant {
    resource: String,
    metadata: AuthorizationMetadata,
    client: Client,
    stored: Value,
    options: ClientOptions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requested_scopes: Option<Vec<String>>,
}

impl Grant {
    /// Explicit scopes supplied to authorization, before metadata defaults or issuer changes.
    pub fn authorization_scopes(&self) -> &[String] {
        &self.options.scopes
    }

    /// Scopes returned by the issuer, or those requested when it omitted that field.
    pub fn granted_scopes(&self) -> Vec<String> {
        match self.stored["token_response"]
            .get("scope")
            .filter(|value| !value.is_null())
        {
            Some(scope) => scope.as_str().and_then(parse_scopes).unwrap_or_default(),
            None => self
                .requested_scopes
                .as_ref()
                .unwrap_or(&self.options.scopes)
                .clone(),
        }
    }

    /// Grant reuse requires the exact canonical resource selected during authorization.
    pub fn matches(&self, endpoint: &str) -> bool {
        canonical_resource(endpoint).is_some_and(|endpoint| endpoint == self.resource)
            && self.valid()
    }

    /// Check the stored token identity even after its access lifetime has elapsed.
    pub fn matches_access_token(&self, token: &str) -> bool {
        self.stored["token_response"]["access_token"].as_str() == Some(token)
    }

    /// Whether the owner can attempt a token refresh.
    pub fn can_refresh(&self) -> bool {
        self.stored["token_response"]["refresh_token"]
            .as_str()
            .is_some()
    }

    /// Expired tokens stay unavailable until the owner completes a serialized refresh.
    pub fn access_token(&self) -> Option<&str> {
        let token = self.stored.get("token_response")?.as_object()?;
        if token
            .get("token_type")?
            .as_str()?
            .eq_ignore_ascii_case("bearer")
        {
            if let Some(duration) = token.get("expires_in") {
                let lifetime = duration.as_u64()?;
                let received = self.stored.get("token_received_at")?.as_u64()?;
                if now() >= received.checked_add(lifetime)? {
                    return None;
                }
            }
            token
                .get("access_token")?
                .as_str()
                .filter(|token| bounded(token, MAX_VALUE, false))
        } else {
            None
        }
    }

    pub fn expires_at(&self) -> Option<u64> {
        let received = self.stored.get("token_received_at")?.as_u64()?;
        let duration = self
            .stored
            .get("token_response")?
            .get("expires_in")?
            .as_u64()?;
        received.checked_add(duration)
    }

    pub fn needs_refresh(&self) -> bool {
        if self.access_token().is_none() {
            return true;
        }
        let Some(expires) = self.expires_at() else {
            return false;
        };
        let lifetime = self.stored["token_response"]["expires_in"]
            .as_u64()
            .unwrap_or(0);
        now().saturating_add(30.min(lifetime / 2)) >= expires
    }

    fn valid(&self) -> bool {
        let Some(resource) = resource_url(&self.resource) else {
            return false;
        };
        let Ok(stored) = serde_json::from_value::<StoredCredentials>(self.stored.clone()) else {
            return false;
        };
        self.resource == resource.to_string()
            && bounded(&self.client.id, 4096, false)
            && self
                .client
                .secret
                .as_ref()
                .is_none_or(|secret| bounded(secret, MAX_VALUE, false))
            && callback_uri(&self.client.redirect_uri).is_some()
            && (1..=2_147_483_647).contains(&self.client.request_timeout_ms)
            && stored.client_id == self.client.id
            && stored.issuer == self.metadata.issuer
            && metadata_valid(&resource, &self.metadata)
            && self.stored.to_string().len() <= MAX_BODY
            && self.options.valid()
            && self.requested_scopes.as_ref().is_none_or(|scopes| {
                scopes.len() <= 64 && scopes.iter().all(|scope| scope_token(scope))
            })
            && self.stored["token_response"]
                .get("scope")
                .filter(|value| !value.is_null())
                .is_none_or(|scope| scope.as_str().and_then(parse_scopes).is_some())
    }
}

/// One in-memory PKCE attempt. The Host owns its deadline and cancellation.
pub(super) struct Pending {
    session: AuthorizationSession,
    store: InMemoryCredentialStore,
    resource: String,
    metadata: AuthorizationMetadata,
    client: Client,
    state: String,
    options: ClientOptions,
    registration_options: ClientOptions,
    requested_scopes: Vec<String>,
}

impl Pending {
    pub fn registration(&self) -> Registration {
        Registration {
            resource: self.resource.clone(),
            issuer: self.metadata.issuer.clone().unwrap_or_default(),
            client: self.client.clone(),
            options: self.registration_options.clone(),
        }
    }
    pub fn url(&self) -> &str {
        self.session.get_authorization_url()
    }

    pub fn state(&self) -> &str {
        &self.state
    }

    /// Invalid callbacks leave the owner's pending attempt available for the legitimate response.
    pub fn matches_callback(&self, callback_url: &str) -> bool {
        if !valid_callback(&self.client.redirect_uri, callback_url) {
            return false;
        }
        let Ok(callback) = Url::parse(callback_url) else {
            return false;
        };
        let mut state = None;
        let mut issuer = None;
        for (key, value) in callback.query_pairs() {
            match key.as_ref() {
                "state" => state = Some(value.into_owned()),
                "iss" => issuer = Some(value.into_owned()),
                _ => (),
            }
        }
        let required = self
            .metadata
            .additional_fields
            .get("authorization_response_iss_parameter_supported")
            .and_then(Value::as_bool)
            == Some(true);
        state.as_deref() == Some(&self.state)
            && match issuer.as_deref() {
                Some(issuer) => self.metadata.issuer.as_deref() == Some(issuer),
                None => !required,
            }
    }

    /// Bind the callback to this listener before RMCP consumes its one-use state.
    pub async fn authorize(self, callback_url: &str) -> Result<Grant, &'static str> {
        if !self.matches_callback(callback_url) {
            return Err("oauth-callback-invalid");
        }
        self.session
            .handle_callback_url(callback_url)
            .await
            .map_err(classify)?;
        let stored = self
            .store
            .load()
            .await
            .map_err(classify)?
            .ok_or("oauth-token-missing")?;
        let grant = Grant {
            resource: self.resource,
            metadata: self.metadata,
            client: self.client,
            stored: serde_json::to_value(stored).map_err(|_| "oauth-token-invalid")?,
            options: self.options,
            requested_scopes: Some(self.requested_scopes),
        };
        if !grant.valid() || grant.access_token().is_none() {
            return Err("oauth-token-invalid");
        }
        Ok(grant)
    }
}

/// Discover the resource's issuer, register a public client when needed and create PKCE state.
#[cfg(test)]
pub(super) async fn begin(
    endpoint: &str,
    redirect_uri: &str,
    options: &ClientOptions,
) -> Result<Pending, &'static str> {
    begin_registered(endpoint, redirect_uri, options, &options.scopes, None).await
}

/// Reuse a registration for the configured client and select the explicit scopes for this attempt.
pub(super) async fn begin_registered(
    endpoint: &str,
    redirect_uri: &str,
    options: &ClientOptions,
    explicit_scopes: &[String],
    registration: Option<&Registration>,
) -> Result<Pending, &'static str> {
    let resource = resource_url(endpoint).ok_or("oauth-resource-invalid")?;
    callback_uri(redirect_uri).ok_or("oauth-callback-invalid")?;
    let attempt_options = ClientOptions {
        scopes: explicit_scopes.to_vec(),
        ..options.clone()
    };
    if !options.valid() || !attempt_options.valid() {
        return Err("oauth-client-invalid");
    }
    let mut manager = manager(&resource, options.request_timeout_ms).await?;
    let resolution = manager.resolve_metadata().await.map_err(classify)?;
    if !resolution.source.is_discovered() || !metadata_valid(&resource, &resolution.metadata) {
        return Err("oauth-metadata-invalid");
    }
    let metadata = resolution.metadata;
    manager.set_metadata(metadata.clone());
    let scopes = if attempt_options.scopes.is_empty() {
        manager.select_initial_scopes(&[]).await
    } else {
        attempt_options.scopes.clone()
    };
    if scopes.len() > 64 || !scopes.iter().all(|scope| scope_token(scope)) {
        return Err("oauth-client-invalid");
    }
    let reusable = registration.filter(|registration| {
        registration.resource == resource.as_str()
            && metadata.issuer.as_deref() == Some(registration.issuer.as_str())
            && registration.client.redirect_uri == redirect_uri
            && registration.options == *options
            && bounded(&registration.client.id, 4096, false)
            && registration
                .client
                .secret
                .as_ref()
                .is_none_or(|secret| bounded(secret, MAX_VALUE, false))
    });
    let client = if let Some(registration) = reusable {
        registration.client.clone()
    } else {
        match &options.client_id {
            Some(id) => Client {
                id: id.clone(),
                secret: None,
                redirect_uri: redirect_uri.into(),
                request_timeout_ms: options.request_timeout_ms,
            },
            None => {
                let scopes: Vec<_> = scopes.iter().map(String::as_str).collect();
                let registered = manager
                    .register_client("Hydra Harness", redirect_uri, &scopes)
                    .await
                    .map_err(classify)?;
                if !bounded(&registered.client_id, 4096, false)
                    || registered
                        .client_secret
                        .as_ref()
                        .is_some_and(|secret| !bounded(secret, MAX_VALUE, false))
                {
                    return Err("oauth-client-invalid");
                }
                Client {
                    id: registered.client_id,
                    secret: registered.client_secret,
                    redirect_uri: redirect_uri.into(),
                    request_timeout_ms: options.request_timeout_ms,
                }
            }
        }
    };
    let store = InMemoryCredentialStore::new();
    manager.set_credential_store(store.clone());
    let mut request = AuthorizationRequest::new(redirect_uri)
        .with_client_name("Hydra Harness")
        .with_preregistered_client(&client.id)
        .with_scopes(scopes.clone());
    if let Some(secret) = &client.secret {
        request = request.with_client_secret(secret);
    }
    let session = AuthorizationSession::new(manager, request)
        .await
        .map_err(|(_, error)| classify(error))?;
    let authorization =
        Url::parse(session.get_authorization_url()).map_err(|_| "oauth-metadata-invalid")?;
    if !endpoint_allowed(&resource, &authorization) {
        return Err("oauth-metadata-invalid");
    }
    let state = authorization
        .query_pairs()
        .find_map(|(key, value)| (key == "state").then(|| value.into_owned()))
        .ok_or("oauth-state-invalid")?;
    Ok(Pending {
        session,
        store,
        resource: resource.to_string(),
        metadata,
        client,
        state,
        options: attempt_options,
        registration_options: options.clone(),
        requested_scopes: scopes,
    })
}

/// Refresh a resource-bound grant. Callers serialize and revision-check its final publication.
pub(super) async fn refresh(endpoint: &str, prior: &Grant) -> Result<Grant, &'static str> {
    if !prior.matches(endpoint) {
        return Err("oauth-grant-invalid");
    }
    let resource = resource_url(endpoint).ok_or("oauth-resource-invalid")?;
    let mut manager = manager(&resource, prior.client.request_timeout_ms).await?;
    let resolution = manager.resolve_metadata().await.map_err(classify)?;
    if !resolution.source.is_discovered()
        || !metadata_valid(&resource, &resolution.metadata)
        || resolution.metadata.issuer != prior.metadata.issuer
        || resolution.metadata.token_endpoint != prior.metadata.token_endpoint
    {
        return Err("oauth-issuer-changed");
    }
    manager.set_metadata(resolution.metadata.clone());
    let store = InMemoryCredentialStore::new();
    store
        .save(serde_json::from_value(prior.stored.clone()).map_err(|_| "oauth-grant-invalid")?)
        .await
        .map_err(classify)?;
    manager.set_credential_store(store.clone());
    let mut config = OAuthClientConfig::new(&prior.client.id, &prior.client.redirect_uri);
    if let Some(secret) = &prior.client.secret {
        config = config.with_client_secret(secret);
    }
    manager.configure_client(config).map_err(classify)?;
    manager.refresh_token().await.map_err(classify)?;
    let stored = store
        .load()
        .await
        .map_err(classify)?
        .ok_or("oauth-token-missing")?;
    let grant = Grant {
        resource: prior.resource.clone(),
        metadata: resolution.metadata,
        client: prior.client.clone(),
        stored: serde_json::to_value(stored).map_err(|_| "oauth-token-invalid")?,
        options: prior.options.clone(),
        requested_scopes: Some(prior.granted_scopes()),
    };
    if !grant.valid() || grant.access_token().is_none() {
        return Err("oauth-token-invalid");
    }
    Ok(grant)
}

async fn manager(resource: &Url, timeout_ms: u64) -> Result<AuthorizationManager, &'static str> {
    AuthorizationManager::new_with_oauth_http_client(
        resource.clone(),
        Arc::new(Http {
            resource: resource.clone(),
            timeout: Duration::from_millis(timeout_ms),
        }),
    )
    .await
    .map_err(classify)
}

fn classify(error: AuthError) -> &'static str {
    match error {
        AuthError::AuthorizationRequired
        | AuthError::TokenExpired
        | AuthError::TokenRefreshRejected(_) => "oauth-authorization-required",
        AuthError::AuthorizationServerMismatch { .. }
        | AuthError::AuthorizationServerMissingIssuer { .. } => "oauth-issuer-invalid",
        AuthError::PkceUnsupported => "oauth-pkce-unsupported",
        AuthError::RegistrationFailed(_) => "oauth-registration-failed",
        AuthError::TokenRefreshFailed(_) => "oauth-refresh-failed",
        AuthError::TokenExchangeFailed(_) => "oauth-token-exchange-failed",
        AuthError::NoAuthorizationSupport => "oauth-unavailable",
        _ => "oauth-protocol-failed",
    }
}

fn bounded(value: &str, limit: usize, empty: bool) -> bool {
    (empty || !value.is_empty()) && value.len() <= limit && !value.chars().any(char::is_control)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn canonical_resource(endpoint: &str) -> Option<String> {
    resource_url(endpoint).map(|url| url.to_string())
}

fn resource_url(endpoint: &str) -> Option<Url> {
    let url = Url::parse(endpoint).ok()?;
    (url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some()
        && url.as_str().len() <= 8192
        && (url.scheme() == "https" || url.scheme() == "http" && literal_loopback(&url)))
    .then_some(url)
}

fn literal_loopback(url: &Url) -> bool {
    url.host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback())
}

fn callback_uri(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "http"
        && literal_loopback(&url)
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.query().is_none()
        && url.path() != "/")
        .then_some(url)
}

fn valid_callback(expected: &str, actual: &str) -> bool {
    let Some(expected) = callback_uri(expected) else {
        return false;
    };
    let Ok(mut actual) = Url::parse(actual) else {
        return false;
    };
    if actual.fragment().is_some() || actual.query().is_none() {
        return false;
    }
    let mut code = false;
    let mut state = false;
    let mut issuer = false;
    for (name, value) in actual.query_pairs() {
        let seen = match name.as_ref() {
            "code" => &mut code,
            "state" => &mut state,
            "iss" => &mut issuer,
            "error" => return false,
            _ => continue,
        };
        if *seen || !bounded(&value, MAX_VALUE, false) {
            return false;
        }
        *seen = true;
    }
    actual.set_query(None);
    code && state && actual == expected
}

fn endpoint_allowed(resource: &Url, url: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some()
        && url.as_str().len() <= 16384
        && (url.scheme() == "https"
            || url.scheme() == "http" && literal_loopback(resource) && literal_loopback(url))
}

fn metadata_valid(resource: &Url, metadata: &AuthorizationMetadata) -> bool {
    let fields = [
        Some(metadata.authorization_endpoint.as_str()),
        Some(metadata.token_endpoint.as_str()),
        metadata.registration_endpoint.as_deref(),
        metadata.issuer.as_deref(),
    ];
    fields.into_iter().flatten().all(|value| {
        Url::parse(value)
            .ok()
            .is_some_and(|url| endpoint_allowed(resource, &url))
    }) && metadata
        .issuer
        .as_ref()
        .is_some_and(|issuer| !issuer.is_empty())
}

struct Http {
    resource: Url,
    timeout: Duration,
}

/// Pin the configured MCP resource to screened addresses without imposing a timeout on its SSE stream.
pub(super) async fn resource_http(
    endpoint: &Url,
    timeout: Duration,
) -> Result<reqwest::Client, &'static str> {
    let resource = resource_url(endpoint.as_str()).ok_or("oauth-resource-invalid")?;
    let addresses = tokio::time::timeout(timeout, addresses(&resource, &resource))
        .await
        .map_err(|_| "oauth-resource-unavailable")?
        .map_err(|_| "oauth-resource-unavailable")?;
    let host = resource.host_str().ok_or("oauth-resource-invalid")?;
    reqwest::Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| "oauth-resource-unavailable")
}

fn network_error() -> OAuthHttpClientError {
    Box::new(io::Error::other("OAuth HTTP request was rejected"))
}

impl OAuthHttpClient for Http {
    fn execute(&self, request: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(async move {
            let redirect_policy = request.redirect_policy;
            let request =
                reqwest::Request::try_from(request.request).map_err(|_| network_error())?;
            let mut target = request.url().clone();
            let initial = target.clone();
            for _ in 0..=4 {
                if !endpoint_allowed(&self.resource, &target) {
                    return Err(network_error());
                }
                let addresses =
                    tokio::time::timeout(self.timeout, addresses(&self.resource, &target))
                        .await
                        .map_err(|_| network_error())??;
                let host = target.host_str().ok_or_else(network_error)?;
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(redirect::Policy::none())
                    .timeout(self.timeout)
                    .resolve_to_addrs(host, &addresses)
                    .build()
                    .map_err(|_| network_error())?;
                let mut outgoing = request.try_clone().ok_or_else(network_error)?;
                *outgoing.url_mut() = target.clone();
                let mut response = client
                    .execute(outgoing)
                    .await
                    .map_err(|_| network_error())?;
                if response.status().is_redirection()
                    && redirect_policy == OAuthHttpRedirectPolicy::Follow
                {
                    // Discovery may relocate within its origin. Credential-bearing POSTs never relocate.
                    if request.method() != reqwest::Method::GET {
                        return Err(network_error());
                    }
                    let location = response
                        .headers()
                        .get(header::LOCATION)
                        .and_then(|value| value.to_str().ok())
                        .ok_or_else(network_error)?;
                    let next = target.join(location).map_err(|_| network_error())?;
                    if next.origin() != initial.origin() {
                        return Err(network_error());
                    }
                    target = next;
                    continue;
                }
                let mut result = hyper::Response::builder()
                    .status(response.status())
                    .version(response.version());
                for (name, value) in response.headers() {
                    result = result.header(name, value);
                }
                if response
                    .content_length()
                    .is_some_and(|length| length > MAX_BODY as u64)
                {
                    return Err(network_error());
                }
                let mut body = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|_| network_error())? {
                    if chunk.len() > MAX_BODY.saturating_sub(body.len()) {
                        return Err(network_error());
                    }
                    body.extend_from_slice(&chunk);
                }
                return result.body(body).map_err(|_| network_error());
            }
            Err(network_error())
        })
    }
}

async fn addresses(resource: &Url, target: &Url) -> Result<Vec<SocketAddr>, OAuthHttpClientError> {
    let host = target
        .host_str()
        .ok_or_else(network_error)?
        .trim_matches(['[', ']']);
    let port = target.port_or_known_default().ok_or_else(network_error)?;
    let endpoints: Vec<_> = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| network_error())?
            .collect()
    };
    let allowed: Vec<_> = endpoints
        .into_iter()
        .filter(|address| {
            public_address(address.ip())
                || literal_loopback(resource) && address.ip().is_loopback()
                || target.host_str() == resource.host_str()
                    && private_literal(resource, address.ip())
        })
        .collect();
    if allowed.is_empty() {
        return Err(network_error());
    }
    Ok(allowed)
}

fn private_literal(resource: &Url, address: IpAddr) -> bool {
    resource
        .host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|ip| {
            ip == address
                && match ip {
                    IpAddr::V4(ip) => ip.is_private(),
                    IpAddr::V6(ip) => ip.is_unique_local(),
                }
        })
}

fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let octets = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && !ip.is_documentation()
                && !ip.is_unspecified()
                && octets[0] != 0
                && octets[0] < 224
                && !(octets[0] == 100 && (64..=127).contains(&octets[1]))
                && !(octets[0] == 198 && matches!(octets[1], 18 | 19))
                && !(octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        }
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or_else(
            || {
                !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && !ip.is_unique_local()
                    && !ip.is_unicast_link_local()
                    && ip.segments()[0] & 0xe000 == 0x2000
                    && !(ip.segments()[0] == 0x2001 && ip.segments()[1] == 0x0db8)
            },
            |ip| public_address(IpAddr::V4(ip)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn scope_tokens_are_bounded_ascii_and_preserve_first_occurrences() {
        assert_eq!(
            parse_scopes("weather.read weather.write weather.read"),
            Some(vec!["weather.read".into(), "weather.write".into()]),
        );
        assert!(parse_scopes(&"x".repeat(512)).is_some());
        assert!(parse_scopes(&vec!["read"; 64].join(" ")).is_some());
        for invalid in [
            "".into(),
            " read".into(),
            "read ".into(),
            "read  write".into(),
            "read\twrite".into(),
            "read\nwrite".into(),
            "read\"write".into(),
            "read\\write".into(),
            "rèad".into(),
            "x".repeat(513),
            vec!["read"; 65].join(" "),
        ] {
            assert!(parse_scopes(&invalid).is_none());
        }
        assert!(ClientOptions::default().valid());
        assert!(!ClientOptions {
            scopes: vec!["read\\write".into()],
            ..ClientOptions::default()
        }
        .valid());
    }

    #[test]
    fn callback_identity_and_singleton_query_fields_are_required() {
        let uri = "http://127.0.0.1:54321/oauth/callback";
        assert!(valid_callback(
            uri,
            &format!("{uri}?code=fixture&state=nonce&iss=https%3A%2F%2Fissuer.example")
        ));
        for suffix in [
            "?code=x",
            "?code=x&state=x&state=y",
            "?code=x&code=y&state=x",
            "?error=denied&state=x",
            "?code=x&state=x#fragment",
        ] {
            assert!(!valid_callback(uri, &format!("{uri}{suffix}")));
        }
        assert!(!valid_callback(
            uri,
            "http://127.0.0.1:54322/oauth/callback?code=x&state=x"
        ));
        assert!(!valid_callback(
            uri,
            "http://user@127.0.0.1:54321/oauth/callback?code=x&state=x"
        ));
    }

    #[test]
    fn resources_and_authorization_endpoints_preserve_transport_policy() {
        assert!(resource_url("http://127.0.0.1:34321/mcp").is_some());
        for invalid in [
            "http://example.test/mcp",
            "https://user:pass@example.test/mcp",
            "file:///mcp",
            "https://example.test/mcp#frag",
        ] {
            assert!(resource_url(invalid).is_none());
        }
        let public = resource_url("https://mcp.example/mcp").unwrap();
        assert!(!endpoint_allowed(
            &public,
            &Url::parse("http://127.0.0.1/token").unwrap()
        ));
        assert!(endpoint_allowed(
            &public,
            &Url::parse("https://login.example/token").unwrap()
        ));
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "198.18.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "2001:db8::1",
        ] {
            assert!(!public_address(address.parse().unwrap()), "{address}");
        }
    }

    async fn issuer() -> (
        String,
        Arc<Mutex<Vec<(String, String)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        issuer_with_token_redirect(None).await
    }

    async fn issuer_with_token_redirect(
        token_redirect: Option<String>,
    ) -> (
        String,
        Arc<Mutex<Vec<(String, String)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let base = origin.clone();
        let task = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                let (headers, body) = loop {
                    let bytes = stream.read(&mut buffer).await.unwrap();
                    assert_ne!(bytes, 0);
                    request.extend_from_slice(&buffer[..bytes]);
                    assert!(request.len() <= 64 * 1024);
                    if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                        let headers = String::from_utf8(request[..end].to_vec()).unwrap();
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break (
                                headers,
                                String::from_utf8(request[end + 4..end + 4 + length].to_vec())
                                    .unwrap(),
                            );
                        }
                    }
                };
                let path = headers
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .to_owned();
                recorded.lock().unwrap().push((path.clone(), body.clone()));
                if path == "/token" {
                    if let Some(target) = &token_redirect {
                        let response = format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        stream.write_all(response.as_bytes()).await.unwrap();
                        stream.shutdown().await.unwrap();
                        continue;
                    }
                }
                let response = if path.starts_with("/.well-known/oauth-protected-resource") {
                    json!({"resource":format!("{base}/mcp"),"authorization_servers":[base],"scopes_supported":["fixture.read"]})
                } else if path.starts_with("/.well-known/oauth-authorization-server")
                    || path.starts_with("/.well-known/openid-configuration")
                {
                    json!({"issuer":base,"authorization_endpoint":format!("{base}/authorize"),"token_endpoint":format!("{base}/token"),
                        "registration_endpoint":format!("{base}/register"),"scopes_supported":["fixture.read"],
                        "response_types_supported":["code"],"code_challenge_methods_supported":["S256"],
                        "token_endpoint_auth_methods_supported":["client_secret_post"],"authorization_response_iss_parameter_supported":true})
                } else if path == "/register" {
                    let registration: Value = serde_json::from_str(&body).unwrap();
                    assert_eq!(registration["token_endpoint_auth_method"], "none");
                    json!({"client_id":"fixture-client","client_secret":"fixture-client-secret","redirect_uris":registration["redirect_uris"]})
                } else if path == "/token" {
                    let values: std::collections::HashMap<_, _> =
                        Url::parse(&format!("http://fixture/?{body}"))
                            .unwrap()
                            .query_pairs()
                            .map(|(key, value)| (key.into_owned(), value.into_owned()))
                            .collect();
                    assert_eq!(values["resource"], format!("{base}/mcp"));
                    assert_eq!(values["client_id"], "fixture-client");
                    let refresh = values["grant_type"] == "refresh_token";
                    if refresh {
                        assert_eq!(values["refresh_token"], "fixture-refresh");
                    } else {
                        assert!(values["code_verifier"].len() >= 43);
                        assert_eq!(values["code"], "fixture-code");
                        assert_eq!(
                            values["redirect_uri"],
                            "http://127.0.0.1:54321/oauth/callback"
                        );
                    }
                    json!({"access_token":if refresh { "fixture-refreshed" } else { "fixture-access" },"token_type":"Bearer","expires_in":3600,"refresh_token":"fixture-refresh"})
                } else {
                    json!({})
                };
                let bytes = serde_json::to_vec(&response).unwrap();
                let header = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                stream.write_all(header.as_bytes()).await.unwrap();
                stream.write_all(&bytes).await.unwrap();
                stream.shutdown().await.unwrap();
            }
        });
        (origin, requests, task)
    }

    #[tokio::test]
    async fn local_issuer_exercises_pkce_registration_persistence_and_refresh() {
        let (origin, requests, server) = issuer().await;
        let endpoint = format!("{origin}/mcp");
        let redirect = "http://127.0.0.1:54321/oauth/callback";
        let pending = begin(&endpoint, redirect, &ClientOptions::default())
            .await
            .unwrap();
        let authorization = Url::parse(pending.url()).unwrap();
        let fields: std::collections::HashMap<_, _> = authorization
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(fields["resource"], endpoint);
        assert_eq!(fields["code_challenge_method"], "S256");
        assert!(!fields["code_challenge"].is_empty());
        assert!(!pending.url().contains("fixture-client-secret"));
        let mut callback = Url::parse(redirect).unwrap();
        callback
            .query_pairs_mut()
            .append_pair("code", "fixture-code")
            .append_pair("state", pending.state())
            .append_pair("iss", &origin);
        assert!(pending.matches_callback(callback.as_str()));
        let without_issuer = format!("{redirect}?code=fixture-code&state={}", pending.state());
        assert!(!pending.matches_callback(&without_issuer));
        assert!(!pending.matches_callback(&callback.as_str().replace("fixture-code", "")));
        assert!(!pending.matches_callback(
            &callback
                .as_str()
                .replace(&format!("state={}", pending.state()), "state=wrong")
        ));
        let grant = pending.authorize(callback.as_str()).await.unwrap();
        assert_eq!(grant.access_token(), Some("fixture-access"));
        assert_eq!(grant.granted_scopes(), ["fixture.read"]);
        assert!(grant.matches(&endpoint));
        assert!(!grant.matches(&format!("{origin}/different")));
        assert!(!grant.needs_refresh());
        let stored = serde_json::to_value(&grant).unwrap();
        let mut legacy = stored.clone();
        legacy.as_object_mut().unwrap().remove("requestedScopes");
        legacy["options"]["scopes"] = json!(["legacy.read"]);
        let legacy: Grant = serde_json::from_value(legacy).unwrap();
        assert_eq!(legacy.granted_scopes(), ["legacy.read"]);
        let mut grant: Grant = serde_json::from_value(stored).unwrap();
        grant.requested_scopes = Some(vec!["fixture.read".into(), "fixture.write".into()]);
        grant.stored["token_response"]["scope"] = json!("fixture.read");
        assert_eq!(grant.granted_scopes(), ["fixture.read"]);
        let refreshed = refresh(&endpoint, &grant).await.unwrap();
        assert_eq!(refreshed.access_token(), Some("fixture-refreshed"));
        assert_eq!(refreshed.granted_scopes(), ["fixture.read"]);
        let mut invalid_scope = grant.clone();
        invalid_scope.stored["token_response"]["scope"] = json!("read  write");
        assert!(!invalid_scope.matches(&endpoint));
        let mut expired = grant.clone();
        expired.stored["token_received_at"] = json!(0);
        assert_eq!(expired.access_token(), None);
        assert!(expired.needs_refresh());
        assert_eq!(
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, _)| path == "/register")
                .count(),
            1
        );
        assert_eq!(
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, _)| path == "/token")
                .count(),
            2
        );
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn preregistered_client_skips_dynamic_registration() {
        let (origin, requests, server) = issuer().await;
        let options = ClientOptions {
            client_id: Some("fixture-client".into()),
            ..ClientOptions::default()
        };
        let pending = begin(
            &format!("{origin}/mcp"),
            "http://127.0.0.1:54321/oauth/callback",
            &options,
        )
        .await
        .unwrap();
        assert!(!pending.state().is_empty());
        assert!(!requests
            .lock()
            .unwrap()
            .iter()
            .any(|(path, _)| path == "/register"));
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn registered_client_is_reused_only_for_matching_registration() {
        let (origin, requests, server) = issuer().await;
        let resource = format!("{origin}/mcp");
        let redirect = "http://127.0.0.1:54321/oauth/callback";
        let options = ClientOptions::default();
        let first = begin(&resource, redirect, &options).await.unwrap();
        let encoded = serde_json::to_vec(&first.registration()).unwrap();
        let registration: Registration = serde_json::from_slice(&encoded).unwrap();
        drop(first);
        let reused = begin_registered(
            &resource,
            redirect,
            &options,
            &options.scopes,
            Some(&registration),
        )
        .await
        .unwrap();
        drop(reused);
        assert_eq!(
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, _)| path == "/register")
                .count(),
            1
        );
        let changed = begin_registered(
            &resource,
            "http://127.0.0.1:54322/oauth/callback",
            &options,
            &options.scopes,
            Some(&registration),
        )
        .await
        .unwrap();
        drop(changed);
        assert_eq!(
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, _)| path == "/register")
                .count(),
            2
        );
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn token_redirect_does_not_forward_authorization_credentials() {
        let forbidden = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = format!("http://{}/capture", forbidden.local_addr().unwrap());
        let (origin, _, server) = issuer_with_token_redirect(Some(target)).await;
        let pending = begin(
            &format!("{origin}/mcp"),
            "http://127.0.0.1:54321/oauth/callback",
            &ClientOptions::default(),
        )
        .await
        .unwrap();
        let mut callback = Url::parse("http://127.0.0.1:54321/oauth/callback").unwrap();
        callback
            .query_pairs_mut()
            .append_pair("state", pending.state())
            .append_pair("code", "fixture-code")
            .append_pair("iss", &origin);
        assert!(pending.authorize(callback.as_str()).await.is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), forbidden.accept())
                .await
                .is_err()
        );
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn resource_client_screens_addresses_and_preserves_redirect_response() {
        for endpoint in ["http://localhost/mcp", "https://192.0.2.1/mcp"] {
            assert!(
                resource_http(&Url::parse(endpoint).unwrap(), Duration::from_secs(1))
                    .await
                    .is_err()
            );
        }
        let forbidden = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = format!("http://{}/capture", forbidden.local_addr().unwrap());
        let (origin, requests, server) = issuer_with_token_redirect(Some(target)).await;
        let endpoint = Url::parse(&format!("{origin}/token")).unwrap();
        let client = resource_http(&endpoint, Duration::from_secs(1))
            .await
            .unwrap();
        let response = client
            .get(endpoint)
            .bearer_auth("fixture-access")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), forbidden.accept())
                .await
                .is_err()
        );
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn resource_dns_budget_does_not_limit_http_stream_duration() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint =
            Url::parse(&format!("http://{}/mcp", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            tokio::time::sleep(Duration::from_millis(30)).await;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
        });
        let client = resource_http(&endpoint, Duration::from_millis(1))
            .await
            .unwrap();
        assert_eq!(
            client
                .get(endpoint)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "ok"
        );
        server.await.unwrap();
    }
}
