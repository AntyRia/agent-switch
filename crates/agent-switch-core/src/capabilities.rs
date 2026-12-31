//! Model capability detection and "recommended profile" defaults.
//!
//! Every provider ships a different reasoning-effort vocabulary and a
//! different context/output budget, and relays frequently accept a value
//! without honouring it. Hard-coding one ladder in the editor is what makes
//! "highest effort + longest context" fail on the next provider.
//!
//! This module has two layers:
//!
//! 1. **Catalog** — a local table of the Claude/GPT model families the two
//!    CLIs know (context, output ceiling, effort ladder). It costs nothing
//!    and covers official models and their relays.
//! 2. **Probe** — one tiny request per candidate effort (16 output tokens)
//!    against the provider. A relay that ignores unknown effort values is
//!    detected with a sentinel value, so the catalog wins instead of a
//!    false positive; a server that validates `effort`/`reasoning` narrows
//!    the ladder to what it actually accepts.
//!
//! `recommend()` turns both into the profile fields the launcher injects:
//! highest supported effort, the model's full context window, its output
//! ceiling, and an auto-compact window that leaves room for that output.

use serde::{Deserialize, Serialize};

use crate::engine::Engine;
use crate::error::{Error, Result};

/// Claude effort ladder (adaptive-reasoning models).
const CLAUDE_EFFORT: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// Codex reasoning-effort ladder used when the installed CLI cannot be
/// queried (the CLI's own catalog also carries `persistent` on newer
/// models).
const CODEX_EFFORT: [&str; 7] = ["low", "medium", "high", "xhigh", "persistent", "max", "ultra"];

/// What one model family is known to support.
#[derive(Debug, Clone, Default)]
struct Catalog {
    context: Option<u32>,
    max_output: Option<u32>,
    efforts: Vec<String>,
    source: &'static str,
    /// True when the model family is actually known. An unknown model gets
    /// no synthetic effort ladder; a known model with an empty ladder really
    /// has no effort control.
    known: bool,
}

/// One selectable effort value plus the description the CLI/provider uses.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EffortOption {
    pub value: String,
    pub label: String,
    pub description: String,
}

/// Result of `detect`: everything the editor needs to pre-fill a profile.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Capabilities {
    pub model: String,
    /// Candidate effort values for this model (highest last).
    pub effort_levels: Vec<String>,
    /// Display options for the effort picker (label + description).
    #[serde(default)]
    pub effort_options: Vec<EffortOption>,
    /// Best value to persist (highest supported / catalog default).
    pub recommended_effort: Option<String>,
    /// True when the provider itself confirmed the ladder.
    pub effort_verified: bool,
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub auto_compact_window: Option<u32>,
    /// Where the numbers came from: `catalog`, `catalog+server`,
    /// `catalog+probe`, or `cli`.
    pub source: String,
    /// Human-readable caveats (shown next to the button).
    pub notes: Vec<String>,
}

/// A recommendation without any network traffic.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Recommendation {
    pub effort: Option<String>,
    #[serde(default)]
    pub effort_options: Vec<EffortOption>,
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub auto_compact_window: Option<u32>,
    pub notes: Vec<String>,
}

impl From<&Capabilities> for Recommendation {
    fn from(caps: &Capabilities) -> Self {
        Recommendation {
            effort: caps.recommended_effort.clone(),
            effort_options: caps.effort_options.clone(),
            context_window: caps.context_window,
            max_output_tokens: caps.max_output_tokens,
            auto_compact_window: caps.auto_compact_window,
            notes: caps.notes.clone(),
        }
    }
}

/// Local model-family table. Matching is on lowercased substrings so dated
/// ids (`claude-opus-4-5-20251101`) and gateway aliases resolve too.
fn catalog(engine: Engine, model: &str) -> Catalog {
    let id = model.trim().to_ascii_lowercase();
    let claude = |context: u32, max_output: u32, efforts: &[&str]| Catalog {
        context: Some(context),
        max_output: Some(max_output),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        source: "catalog",
        known: true,
    };
    match engine {
        Engine::Claude => {
            let fifth = id.contains("opus-5-5")
                || id.contains("sonnet-5-5")
                || id.contains("haiku-5-5")
                || id.contains("fable-5")
                || id.contains("opus-5")
                || id.contains("sonnet-5");
            let million = fifth
                || id.contains("opus-4-8")
                || id.contains("opus-4-7")
                || id.contains("opus-4-6")
                || id.contains("sonnet-4-6");
            if fifth || million {
                return claude(1_000_000, 128_000, &CLAUDE_EFFORT);
            }
            if id.contains("opus-4-5")
                || id.contains("sonnet-4-5")
                || id.contains("haiku-4-5")
            {
                // 4.5-family models predate adaptive effort: the API rejects
                // an effort field for them.
                return Catalog {
                    context: Some(200_000),
                    max_output: Some(64_000),
                    efforts: Vec::new(),
                    source: "catalog",
                    known: true,
                };
            }
            if id.contains("[1m]") {
                // A gateway alias that explicitly asks for the 1M window
                // (deepseek-flash[1m], qwen[1m], …). The window is known,
                // but the effort ladder is NOT: a self-hosted/relay model
                // may have no reasoning-effort concept at all. Leave it
                // empty until the provider is probed or the user types one.
                return Catalog {
                    context: Some(1_000_000),
                    max_output: Some(128_000),
                    efforts: Vec::new(),
                    source: "catalog",
                    known: false,
                };
            }
            // Unknown Claude-compatible model (self-hosted vLLM, a relay's
            // own alias): context comes from the server when it advertises
            // `max_model_len`, otherwise leave it unset. 32k is the common
            // vLLM output ceiling. No synthetic effort ladder.
            Catalog {
                context: None,
                max_output: Some(32_000),
                efforts: Vec::new(),
                source: "catalog",
                known: false,
            }
        }
        Engine::Codex => {
            // The installed CLI's own catalog is authoritative: it knows
            // the per-model ladder (including `persistent`) and the real
            // context window. Guessing from an API probe is what made the
            // editor offer the wrong levels before.
            if let Some(entry) = crate::codex::catalog_model(&id) {
                let mut efforts: Vec<String> = entry
                    .supported_reasoning_levels
                    .iter()
                    .map(|level| level.effort.clone())
                    .collect();
                if efforts.is_empty() {
                    efforts = CODEX_EFFORT.iter().map(|e| e.to_string()).collect();
                }
                return Catalog {
                    // The model's maximum configurable window, not the
                    // conservative default: the user asked for the longest
                    // context the model can take.
                    context: entry.max_context_window.or(entry.context_window),
                    max_output: None,
                    efforts,
                    source: "cli",
                    known: true,
                };
            }
            // Unknown Codex model (a self-hosted vLLM alias, …): the CLI
            // catalog does not know it, so do NOT invent a ladder. The TUI
            // still gets the stock fallback ladder from `render_model_catalog`
            // (it needs one), but capability detection stays honest.
            Catalog {
                context: None,
                max_output: None,
                efforts: Vec::new(),
                source: "catalog",
                known: false,
            }
        }
    }
}

/// The auto-compact point that leaves room for the output ceiling while
/// keeping as much of the context as safely possible: never above 75% of
/// the window, and never so close that `max_output` no longer fits.
/// Human label for an effort value, matching the Codex CLI's picker.
fn effort_label(value: &str) -> String {
    match value {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "persistent" => "Persistent",
        "max" => "Max",
        "ultra" => "Ultra",
        other => other,
    }
    .to_string()
}

fn fallback_effort_description(value: &str) -> String {
    match value {
        "none" => "No extended reasoning — fastest and cheapest",
        "minimal" => "Smallest reasoning budget",
        "low" => "Fast responses with lighter reasoning",
        "medium" => "Balances speed and reasoning depth for everyday tasks",
        "high" => "Greater reasoning depth for complex problems",
        "xhigh" => "Extra high reasoning depth for complex problems",
        "persistent" => "Keep working on long-running tasks",
        "max" => "Maximum reasoning depth for the hardest problems",
        "ultra" => "Maximum reasoning with automatic task delegation",
        _ => "",
    }
    .to_string()
}

/// Picker options for the editor: descriptions come from the CLI catalog
/// when available, otherwise from the stock wording.
fn build_effort_options(engine: Engine, model: &str, levels: &[String]) -> Vec<EffortOption> {
    let cli = if engine == Engine::Codex {
        crate::codex::catalog_model(model)
    } else {
        None
    };
    levels
        .iter()
        .map(|value| {
            let description = cli
                .and_then(|entry| {
                    entry
                        .supported_reasoning_levels
                        .iter()
                        .find(|level| level.effort.eq_ignore_ascii_case(value))
                })
                .map(|level| level.description.clone())
                .filter(|description| !description.is_empty())
                .unwrap_or_else(|| fallback_effort_description(value));
            EffortOption {
                value: value.clone(),
                label: effort_label(value),
                description,
            }
        })
        .collect()
}

/// Highest sensible default: `max` for single-agent work. `ultra` is a
/// multi-agent mode and `persistent` is a long-running-task mode, so neither
/// is a safe default; both stay selectable.
fn preferred_effort(levels: &[String]) -> Option<String> {
    if levels.iter().any(|level| level == "max") {
        return Some("max".to_string());
    }
    levels
        .iter()
        .rev()
        .find(|level| level.as_str() != "ultra" && level.as_str() != "persistent")
        .cloned()
}

fn compact_window(context: u32, max_output: Option<u32>) -> u32 {
    // Mirror the CLIs' natural behaviour (Codex compacts at 90% of the
    // resolved window) while still reserving room for one response:
    // never above 90%, never so close that the output ceiling cannot fit.
    // Unknown output ceilings reserve a conservative 32k + 32k.
    let output = max_output.unwrap_or(32_000).saturating_add(32_000);
    let by_room = context.saturating_sub(output);
    let by_pct = context.saturating_mul(9) / 10;
    let chosen = by_room.min(by_pct);
    let floor = 100_000.min(context.saturating_mul(3) / 4);
    chosen.max(floor)
}

/// Recommendation without probing: catalog + optional server `max_model_len`.
pub fn recommend(engine: Engine, model: &str, server_max_len: Option<u32>) -> Recommendation {
    let mut catalog = catalog(engine, model);
    let mut notes = Vec::new();
    if catalog.context.is_none() {
        if let Some(server) = server_max_len.filter(|n| *n > 0) {
            catalog.context = Some(server);
            catalog.source = "catalog+server";
            notes.push(format!("context window from the server: {server}"));
        } else if engine == Engine::Codex {
            // The safe Codex default (its generated catalog uses the same).
            catalog.context = Some(272_000);
            notes.push("context window not advertised; using the CLI default".to_string());
        } else {
            notes.push(
                "context window unknown for this model; fetch the model list or enter it"
                    .to_string(),
            );
        }
    }
    let context = catalog.context;
    let auto_compact = context.map(|window| compact_window(window, catalog.max_output));
    if catalog.source == "cli" {
        notes.push(
            "context uses the CLI's maximum configurable window; lower it if the provider rejects the request"
                .to_string(),
        );
    }
    if !catalog.known {
        notes.push(
            "this model does not declare reasoning levels; leave effort empty or enter a custom value"
                .to_string(),
        );
    } else if catalog.efforts.is_empty() {
        notes.push("this model has no reasoning-effort control".to_string());
    }
    // `max` is the highest single-agent level; `ultra` (multi-agent) and
    // `persistent` (long-running mode) stay selectable but are not defaults.
    let effort = preferred_effort(&catalog.efforts);
    let effort_options = build_effort_options(engine, model, &catalog.efforts);
    Recommendation {
        effort,
        effort_options,
        context_window: context,
        max_output_tokens: catalog.max_output,
        auto_compact_window: auto_compact,
        notes,
    }
}

/// Fields needed for a probe, mirroring the editor's connection inputs.
pub struct ProbeInput<'a> {
    pub engine: Engine,
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub model: &'a str,
    pub auth_mode: Option<&'a str>,
    pub official: bool,
    pub ca_cert: Option<&'a str>,
    pub server_max_len: Option<u32>,
    pub proxy_policy: crate::http::ProxyPolicy,
}

/// Detect capabilities. `probe` false = catalog + server metadata only (no
/// model calls); true = also send the sentinel/effort probes.
pub fn detect(input: &ProbeInput<'_>, probe: bool) -> Result<Capabilities> {
    let mut catalog = catalog(input.engine, input.model);
    let mut notes = Vec::new();
    // A subscription login has no API key to send; the probe cannot run.
    let probe_requested = probe;
    let probe = probe && !(input.official && input.api_key.trim().is_empty());
    if probe_requested && !probe {
        notes.push("official profile without an API key; probe skipped".to_string());
    }
    if catalog.context.is_none() {
        if let Some(server) = input.server_max_len.filter(|n| *n > 0) {
            catalog.context = Some(server);
            catalog.source = "catalog+server";
            notes.push(format!("context window from the server: {server}"));
        } else if input.engine == Engine::Codex {
            catalog.context = Some(272_000);
            notes.push("context window not advertised; using the CLI default".to_string());
        } else {
            notes.push(
                "context window unknown for this model; fetch the model list or enter it"
                    .to_string(),
            );
        }
    }
    let mut recommended = preferred_effort(&catalog.efforts);
    let mut verified = false;
    // Codex's own CLI catalog is already the authoritative ladder (including
    // persistent and per-model context). Do not second-guess it with an API
    // probe that can only see what the relay accepts.
    let cli_catalog = input.engine == Engine::Codex && catalog.source == "cli";
    if cli_catalog {
        notes.push(
            "reasoning levels and context window from the installed Codex CLI (codex debug models)"
                .to_string(),
        );
        notes.push(
            "context uses the CLI's maximum configurable window; lower it if the provider rejects the request"
                .to_string(),
        );
    } else if probe {
        let outcome = match input.engine {
            Engine::Claude => probe_claude(input)?,
            Engine::Codex => probe_codex(input)?,
        };
        verified = outcome.confirmed;
        notes.extend(outcome.notes);
        if !outcome.accepted.is_empty() {
            // A strict provider accepts only a subset (a vLLM may take
            // low/high/xhigh but reject medium and max). Keep exactly the
            // accepted values; do not assume lower levels work.
            if catalog.known && !catalog.efforts.is_empty() {
                catalog
                    .efforts
                    .retain(|level| outcome.accepted.iter().any(|accepted| accepted == level));
            } else {
                catalog.efforts = outcome.accepted.clone();
            }
            if !catalog.efforts.is_empty() {
                recommended = preferred_effort(&catalog.efforts);
                catalog.source = "catalog+probe";
            }
        } else if outcome.confirmed {
            // Every value was rejected: the model has no effort control.
            recommended = None;
            catalog.efforts.clear();
            catalog.source = "catalog+probe";
        }
    }
    if catalog.efforts.is_empty() {
        if catalog.known {
            notes.push("this model has no reasoning-effort control".to_string());
        } else {
            notes.push(
                "this model does not declare reasoning levels; leave effort empty or enter a custom value"
                    .to_string(),
            );
        }
    }
    let context = catalog.context;
    let effort_options = build_effort_options(input.engine, input.model, &catalog.efforts);
    Ok(Capabilities {
        model: input.model.to_string(),
        effort_levels: catalog.efforts,
        effort_options,
        recommended_effort: recommended,
        effort_verified: verified,
        context_window: context,
        max_output_tokens: catalog.max_output,
        auto_compact_window: context.map(|window| compact_window(window, catalog.max_output)),
        source: catalog.source.to_string(),
        notes,
    })
}

/// One Claude Messages request carrying an effort value.
fn claude_effort_request(
    input: &ProbeInput<'_>,
    effort: &str,
) -> Result<(u16, String)> {
    let url = format!("{}/v1/messages", input.base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": input.model,
        "max_tokens": 16,
        "messages": [{ "role": "user", "content": "ping" }],
        "output_config": { "effort": effort },
    })
    .to_string();
    post_json(input, &url, &body)
}

fn codex_effort_request(
    input: &ProbeInput<'_>,
    effort: &str,
) -> Result<(u16, String)> {
    let url = format!("{}/responses", input.base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": input.model,
        "input": "ping",
        "max_output_tokens": 16,
        "reasoning": { "effort": effort },
    })
    .to_string();
    post_json(input, &url, &body)
}

fn post_json(input: &ProbeInput<'_>, url: &str, body: &str) -> Result<(u16, String)> {
    let (agent, _proxy) = crate::http::client_for_policy(url, input.ca_cert, input.proxy_policy)?;
    let mut request = agent
        .post(url)
        .set("content-type", "application/json")
        .timeout(crate::http::PROBE_TIMEOUT);
    if input.engine == Engine::Claude {
        request = request.set("anthropic-version", "2023-06-01");
    }
    let key_header = input.engine == Engine::Claude
        && (input.official
            || matches!(
                input.auth_mode,
                Some(mode) if mode.trim().eq_ignore_ascii_case("api_key")
            ));
    request = if key_header {
        request.set("x-api-key", input.api_key)
    } else {
        request.set("Authorization", &format!("Bearer {}", input.api_key))
    };
    match request.send_string(body) {
        Ok(response) => {
            let status = response.status();
            let text = response.into_string().unwrap_or_default();
            Ok((status, text))
        }
        Err(ureq::Error::Status(status, response)) => {
            let text = response.into_string().unwrap_or_default();
            Ok((status, text))
        }
        Err(error) => Err(Error::Other(format!("unreachable: {error}"))),
    }
}

/// True when the error body blames the effort/reasoning field (as opposed to
/// auth, model, quota or a transient upstream failure).
fn effort_rejection(body: &str) -> bool {
    let text = body.to_ascii_lowercase();
    // Only the field names count: a generic "invalid request" is equally
    // likely to be a bad key or model, and must not clear the ladder.
    text.contains("effort") || text.contains("reasoning") || text.contains("output_config")
}

fn auth_failure(status: u16) -> bool {
    status == 401 || status == 403
}

/// Probe the Claude ladder. The sentinel `bogus` distinguishes a validating
/// server (400) from a relay that accepts anything (200).
struct ProbeOutcome {
    /// Every value the provider actually accepted, in ladder order.
    accepted: Vec<String>,
    /// True when the whole ladder was tested without an inconclusive error.
    confirmed: bool,
    notes: Vec<String>,
}

/// Probe a ladder: one sentinel first (to detect relays that ignore unknown
/// values), then every real level. We must test every level, not assume
/// lower values work after finding a high one — a vLLM can accept
/// `low/high/xhigh` while rejecting `medium` and `max`.
fn probe_efforts(
    sentinel: &str,
    ladder: &[&str],
    lenient_note: &str,
    endpoint_note: &str,
    request: impl Fn(&str) -> Result<(u16, String)> + Sync,
) -> Result<ProbeOutcome> {
    let mut notes = Vec::new();
    let (sentinel_status, sentinel_body) = request(sentinel)?;
    if auth_failure(sentinel_status) {
        return Err(Error::Other(
            "authentication failed while probing effort".into(),
        ));
    }
    if (200..300).contains(&sentinel_status) {
        notes.push(lenient_note.to_string());
        return Ok(ProbeOutcome {
            accepted: Vec::new(),
            confirmed: false,
            notes,
        });
    }
    if sentinel_status == 404 || sentinel_status == 405 || sentinel_status >= 500 {
        notes.push(endpoint_note.to_string());
        return Ok(ProbeOutcome {
            accepted: Vec::new(),
            confirmed: false,
            notes,
        });
    }
    if !effort_rejection(&sentinel_body) {
        notes.push(format!(
            "effort probe rejected with HTTP {sentinel_status}; using the catalog"
        ));
        return Ok(ProbeOutcome {
            accepted: Vec::new(),
            confirmed: false,
            notes,
        });
    }

    // Probe every candidate level concurrently (preserving ladder order) so
    // a 5-7 level ladder finishes in ~1 RTT instead of 5-7 serial RTTs.
    let results: Vec<(&str, Result<(u16, String)>)> = std::thread::scope(|s| {
        let handles: Vec<_> = ladder
            .iter()
            .map(|&level| {
                let req = &request;
                s.spawn(move || (level, req(level)))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or(("", Err(Error::Other("probe worker panicked".into()))))
            })
            .collect()
    });

    let mut accepted = Vec::new();
    let mut confirmed = true;
    for (level, res) in results {
        let (status, body) = res?;
        if auth_failure(status) {
            return Err(Error::Other(
                "authentication failed while probing effort".into(),
            ));
        }
        if (200..300).contains(&status) {
            accepted.push(level.to_string());
            continue;
        }
        if effort_rejection(&body) {
            continue;
        }
        notes.push(format!(
            "effort '{}' probe inconclusive (HTTP {status}); partial result kept",
            level
        ));
        confirmed = false;
    }
    if !confirmed {
        return Ok(ProbeOutcome {
            accepted,
            confirmed: false,
            notes,
        });
    }

    if accepted.is_empty() {
        notes.push("provider rejected every effort value".to_string());
    } else {
        notes.push(format!(
            "provider accepted: {}",
            accepted.join(", ")
        ));
    }
    Ok(ProbeOutcome {
        accepted,
        confirmed: true,
        notes,
    })
}

fn probe_claude(input: &ProbeInput<'_>) -> Result<ProbeOutcome> {
    probe_efforts(
        "bogus_effort",
        &CLAUDE_EFFORT,
        "provider accepts arbitrary effort values; no declared ladder",
        "effort probe inconclusive (HTTP endpoint unavailable); using the catalog",
        |level| claude_effort_request(input, level),
    )
}

fn probe_codex(input: &ProbeInput<'_>) -> Result<ProbeOutcome> {
    probe_efforts(
        "bogus-effort",
        &CODEX_EFFORT,
        "provider accepts arbitrary reasoning effort; no declared ladder",
        "provider has no usable /responses endpoint; effort left to the catalog",
        |level| codex_effort_request(input, level),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_covers_the_fifth_generation_and_falls_back() {
        let c = catalog(Engine::Claude, "claude-opus-5-5");
        assert_eq!(c.context, Some(1_000_000));
        assert_eq!(c.max_output, Some(128_000));
        assert_eq!(c.efforts.last().map(String::as_str), Some("max"));

        let c = catalog(Engine::Claude, "claude-sonnet-4-5-20250929");
        assert_eq!(c.context, Some(200_000));
        assert_eq!(c.max_output, Some(64_000));
        assert!(c.efforts.is_empty());

        let c = catalog(Engine::Claude, "deepseek-flash[1m]");
        assert_eq!(c.context, Some(1_000_000));
        // A gateway alias gets its window but no invented effort ladder.
        assert!(c.efforts.is_empty());
        assert!(!c.known);
    }

    #[test]
    fn recommendation_keeps_output_room() {
        let r = recommend(Engine::Claude, "claude-opus-5-5", None);
        assert_eq!(r.context_window, Some(1_000_000));
        assert_eq!(r.max_output_tokens, Some(128_000));
        let compact = r.auto_compact_window.unwrap();
        assert!(compact + 128_000 < 1_000_000, "compact={compact}");
        assert!(compact >= 700_000, "should keep most of the 1M window");

        let r = recommend(Engine::Claude, "qwen4-35b", Some(262_144));
        assert_eq!(r.context_window, Some(262_144));
        assert!(r.auto_compact_window.unwrap() < 262_144);
    }

    #[test]
    fn compact_never_swallows_a_small_window() {
        for context in [131_072u32, 200_000, 262_144, 1_000_000] {
            let compact = compact_window(context, Some(64_000));
            assert!(compact < context, "{compact} !< {context}");
            assert!(compact >= 100_000.min(context * 3 / 4));
        }
    }

    #[test]
    fn large_context_uses_the_models_natural_ninety_percent() {
        // Codex's own natural auto-compact: 90% of the resolved window.
        assert_eq!(compact_window(872_000, None), 784_800);
        // A 1M Claude model reserves its 128K output ceiling instead of
        // compacting at an arbitrary 75%.
        assert_eq!(compact_window(1_000_000, Some(128_000)), 840_000);
    }

    #[test]
    fn effort_rejections_do_not_swallow_ambiguous_errors() {
        assert!(effort_rejection("unsupported effort value"));
        assert!(!effort_rejection("model not found"));
        assert!(!effort_rejection("invalid api key"));
        assert!(!effort_rejection("upstream service temporarily unavailable"));
    }

    #[test]
    fn unknown_claude_models_do_not_guess_a_context_window() {
        let rec = recommend(Engine::Claude, "qwen4-35b", None);
        assert_eq!(rec.context_window, None);
        assert_eq!(rec.auto_compact_window, None);
        assert!(rec.notes.iter().any(|note| note.contains("unknown")));
    }

    #[test]
    fn codex_recommends_max_not_ultra() {
        // With the CLI catalog available the known ladder applies; in a
        // unit test the CLI is unavailable, so no ladder is invented.
        let levels = ["low", "medium", "high", "xhigh", "max", "ultra"]
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>();
        assert_eq!(preferred_effort(&levels).as_deref(), Some("max"));

        let rec = recommend(Engine::Codex, "gpt-6.2-sol", Some(1_000_000));
        assert_eq!(rec.effort, None);
        assert!(rec.effort_options.is_empty());
        assert_eq!(rec.context_window, Some(1_000_000));
        assert!(rec.auto_compact_window.unwrap() > 600_000);
    }

    #[test]
    fn official_subscription_probe_is_skipped_without_a_key() {
        let input = ProbeInput {
            engine: Engine::Claude,
            base_url: "https://api.anthropic.com",
            api_key: "",
            model: "claude-opus-5-5",
            auth_mode: Some("api_key"),
            official: true,
            ca_cert: None,
            server_max_len: None,
            proxy_policy: crate::http::ProxyPolicy::Auto,
        };
        let caps = detect(&input, true).unwrap();
        assert_eq!(caps.recommended_effort.as_deref(), Some("max"));
        assert!(!caps.effort_verified);
        assert!(caps.notes.iter().any(|note| note.contains("probe skipped")));
    }
}
