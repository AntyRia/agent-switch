use crate::engine::Engine;
use crate::error::Result;
use crate::profile_store::ProfileStore;
use crate::settings::Settings;

/// Result of a provider health check.
pub struct TestResult {
    pub ok: bool,
    pub status: u16,
    pub model_count: Option<u32>,
    pub message: String,
}

/// Health check for a keyless `official` subscription provider: verifies that
/// the mandatory global proxy is configured and checks whether the profile's
/// isolated home holds an active official login.
pub fn test_official_subscription(
    store: &ProfileStore,
    profile_id: Option<&str>,
    engine: Engine,
    settings: &Settings,
) -> TestResult {
    let Some(proxy) = settings.proxy_url() else {
        return TestResult {
            ok: false,
            status: 0,
            model_count: None,
            message: "official direct providers require a global proxy — configure proxy host and port in Settings first".to_string(),
        };
    };
    let Some(id) = profile_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return TestResult {
            ok: true,
            status: 0,
            model_count: None,
            message: format!("proxy ready ({proxy}) — run Log in (official account) to sign in"),
        };
    };
    let auth = crate::runtime::official_auth_status(store, id, engine);
    if auth.logged_in {
        let mode = auth
            .mode
            .as_deref()
            .map(|m| format!(" ({m})"))
            .unwrap_or_default();
        TestResult {
            ok: true,
            status: 0,
            model_count: None,
            message: format!("official account signed in{mode} · proxy {proxy}"),
        }
    } else {
        TestResult {
            ok: false,
            status: 0,
            model_count: None,
            message: "not signed in — click Log in (official account) first, or provide an API key".to_string(),
        }
    }
}

/// Health-check the given fields for the given engine: the codex engine
/// uses the OpenAI-style `GET /models`, the claude engine uses a real
/// 1-token Anthropic Messages request (an empty model is auto-detected
/// from the provider's list first).
///
/// `official` marks the vendor-direct provider type: with no key there is
/// nothing to call (the subscription login state is local to the isolated
/// home) — instead of a misleading 401 the check reports that. With a key
/// the official claude endpoint is probed with the vendor's `x-api-key`
/// header (officials reject the relay's Bearer convention).
pub fn test_engine(
    engine: Engine,
    base_url: &str,
    api_key: &str,
    model: &str,
    auth_mode: Option<&str>,
    official: bool,
    ca_cert: Option<&str>,
) -> Result<TestResult> {
    test_engine_with_policy(
        engine,
        base_url,
        api_key,
        model,
        auth_mode,
        official,
        ca_cert,
        crate::http::ProxyPolicy::Auto,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn test_engine_with_policy(
    engine: Engine,
    base_url: &str,
    api_key: &str,
    model: &str,
    auth_mode: Option<&str>,
    official: bool,
    ca_cert: Option<&str>,
    policy: crate::http::ProxyPolicy,
) -> Result<TestResult> {
    if official && api_key.trim().is_empty() {
        return Ok(TestResult {
            ok: true,
            status: 0,
            model_count: None,
            message: "no key set — a subscription login cannot be tested from here (run the login action once, then launch)".to_string(),
        });
    }
    match engine {
        Engine::Codex => test_connection_with_policy(base_url, api_key, ca_cert, policy),
        Engine::Claude => test_anthropic_with_policy(
            base_url,
            api_key,
            model,
            if official { Some("api_key") } else { auth_mode },
            ca_cert,
            policy,
        ),
    }
}

/// Human-readable failure for a non-2xx response: 401/403 say
/// "authentication failed"; anything else carries a short snippet of the
/// server's error body (that is what tells the user *why* — e.g. "The model
/// `claude-sonnet-4-5` does not exist").
fn failure_message(status: u16, body: &str) -> String {
    if status == 401 || status == 403 {
        return "authentication failed".to_string();
    }
    let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let snippet: String = flat.chars().take(200).collect();
    if snippet.trim().is_empty() {
        format!("server returned status {status}")
    } else {
        format!("server returned status {status}: {snippet}")
    }
}

/// POST `<base_url>/v1/messages` with a 1-token request. `auth_mode` of
/// "api_key" sends `x-api-key`; anything else sends `Authorization: Bearer`
/// (the relay convention and the default).
///
/// An empty `model` is the "not picked yet" state: the first model from the
/// provider's list is used instead, because relays and vLLM reject an empty
/// model name with a 400.
pub fn test_anthropic(
    base_url: &str,
    api_key: &str,
    model: &str,
    auth_mode: Option<&str>,
    ca_cert: Option<&str>,
) -> Result<TestResult> {
    test_anthropic_with_policy(
        base_url,
        api_key,
        model,
        auth_mode,
        ca_cert,
        crate::http::ProxyPolicy::Auto,
    )
}

pub fn test_anthropic_with_policy(
    base_url: &str,
    api_key: &str,
    model: &str,
    auth_mode: Option<&str>,
    ca_cert: Option<&str>,
    policy: crate::http::ProxyPolicy,
) -> Result<TestResult> {
    let trimmed = model.trim();
    let (model, auto) = if trimmed.is_empty() {
        match crate::models::fetch_models_with_policy(
            Engine::Claude,
            base_url,
            api_key,
            auth_mode,
            ca_cert,
            policy,
        ) {
            Ok(list) if !list.models.is_empty() => (list.models[0].clone(), true),
            Ok(list) if !list.ok && list.message.contains("proxy") => {
                return Ok(TestResult {
                    ok: false,
                    status: 0,
                    model_count: None,
                    message: list.message,
                });
            }
            _ => {
                return Ok(TestResult {
                    ok: false,
                    status: 0,
                    model_count: None,
                    message: "no model set, and the model list could not be auto-fetched — set a model or check the base URL".to_string(),
                })
            }
        }
    } else {
        (trimmed.to_string(), false)
    };

    let url = format!("{}/v1/messages", base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": model,
        "max_tokens": 1,
        "messages": [{ "role": "user", "content": "ping" }],
    })
    .to_string();
    let (agent, proxy) = match crate::http::client_for_policy(&url, ca_cert, policy) {
        Ok(pair) => pair,
        Err(e) => {
            return Ok(TestResult {
                ok: false,
                status: 0,
                model_count: None,
                message: e.to_string(),
            });
        }
    };
    let attempt = || {
        let mut request = agent
            .post(&url)
            .set("content-type", "application/json")
            .set("anthropic-version", "2023-06-01")
            .timeout(crate::http::PROBE_TIMEOUT);
        match auth_mode {
            Some(m) if m.trim().eq_ignore_ascii_case("api_key") => {
                request = request.set("x-api-key", api_key)
            }
            _ => request = request.set("Authorization", &format!("Bearer {api_key}")),
        }
        request.send_string(&body)
    };
    match crate::http::with_retry(attempt) {
        Ok(response) => {
            let status = response.status();
            let ok = (200..300).contains(&status);
            Ok(TestResult {
                ok,
                status,
                model_count: None,
                message: if ok {
                    let note = if auto { " (model auto-detected)" } else { "" };
                    format!("connected to {url}{note}")
                } else {
                    failure_message(status, &response.into_string().unwrap_or_default())
                },
            })
        }
        Err(ureq::Error::Status(status, response)) => {
            let body = response.into_string().unwrap_or_default();
            Ok(TestResult {
                ok: false,
                status,
                model_count: None,
                message: failure_message(status, &body),
            })
        }
        Err(e) => Ok(TestResult {
            ok: false,
            status: 0,
            model_count: None,
            message: format!("unreachable: {e}{}", crate::http::proxy_note(&proxy)),
        }),
    }
}

/// GET `<base_url>/models` with the given bearer key (20 s timeout, one
/// retry on a transport-level failure, through the same proxy as the
/// launched CLI — see [`crate::http::proxy_for`]).
pub fn test_connection(base_url: &str, api_key: &str, ca_cert: Option<&str>) -> Result<TestResult> {
    test_connection_with_policy(base_url, api_key, ca_cert, crate::http::ProxyPolicy::Auto)
}

pub fn test_connection_with_policy(
    base_url: &str,
    api_key: &str,
    ca_cert: Option<&str>,
    policy: crate::http::ProxyPolicy,
) -> Result<TestResult> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let (agent, proxy) = match crate::http::client_for_policy(&url, ca_cert, policy) {
        Ok(pair) => pair,
        Err(e) => {
            return Ok(TestResult {
                ok: false,
                status: 0,
                model_count: None,
                message: e.to_string(),
            });
        }
    };
    let attempt = || {
        agent
            .get(&url)
            .set("Authorization", &format!("Bearer {api_key}"))
            .timeout(crate::http::PROBE_TIMEOUT)
            .call()
    };
    match crate::http::with_retry(attempt) {
        Ok(response) => {
            let status = response.status();
            let body = response.into_string().unwrap_or_default();
            let model_count = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("data")?.as_array()?.len().try_into().ok());
            let ok = (200..300).contains(&status);
            Ok(TestResult {
                ok,
                status,
                model_count,
                message: if ok {
                    format!("connected to {url}")
                } else {
                    failure_message(status, &body)
                },
            })
        }
        Err(ureq::Error::Status(status, response)) => {
            let body = response.into_string().unwrap_or_default();
            Ok(TestResult {
                ok: false,
                status,
                model_count: None,
                message: failure_message(status, &body),
            })
        }
        Err(e) => Ok(TestResult {
            ok: false,
            status: 0,
            model_count: None,
            message: format!("unreachable: {e}{}", crate::http::proxy_note(&proxy)),
        }),
    }
}
