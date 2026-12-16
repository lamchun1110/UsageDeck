mod auth;
mod cli;
mod client;
mod discovery;
#[cfg(target_os = "macos")]
pub(crate) mod macos_cloud;
mod mapper;

use std::path::PathBuf;

use chrono::Utc;
use serde_json::{json, Value};
use thiserror::Error;

use crate::models::{
    MetricDefinition, MetricSection, ProviderDefinition, ProviderSnapshot, QuotaWindow,
    UsageHistory,
};

use self::{
    auth::{load_token, AccessTokenCache},
    cli::CliUsage,
    client::{AntigravityClient, CloudOutcome, CloudUserAgent, RefreshOutcome},
    discovery::discover,
    mapper::{
        build_legacy_quotas, parse_cloud_models, parse_command_model_configs, parse_quota_buckets,
        parse_quota_summary, parse_user_status,
    },
};

const QUOTA_SUMMARY_PATH: &str = "/v1internal:retrieveUserQuotaSummary";
const FETCH_MODELS_PATH: &str = "/v1internal:fetchAvailableModels";
const LOAD_CODE_ASSIST_PATH: &str = "/v1internal:loadCodeAssist";
const RETRIEVE_QUOTA_PATH: &str = "/v1internal:retrieveUserQuota";

pub(crate) fn definition() -> ProviderDefinition {
    ProviderDefinition {
        id: "antigravity".into(),
        display_name: "Antigravity".into(),
        short_name: "A".into(),
        fallback_enabled: false,
        local_usage_source_note: None,
        links: vec![],
        options: Vec::new(),
        metrics: vec![
            MetricDefinition::quota(
                "antigravity.geminiPro",
                "Session",
                "geminiPro",
                // Google supplies a reset time even when this window has zero usage.
                false,
                true,
                MetricSection::AlwaysVisible,
                true,
                "S",
            ),
            MetricDefinition::quota(
                "antigravity.geminiWeekly",
                "Weekly",
                "geminiWeekly",
                false,
                true,
                MetricSection::AlwaysVisible,
                true,
                "W",
            ),
            MetricDefinition::quota(
                "antigravity.claude",
                "Claude",
                "claude",
                true,
                true,
                MetricSection::OnDemand,
                false,
                "C",
            ),
            MetricDefinition::quota(
                "antigravity.claudeWeekly",
                "Claude Weekly",
                "claudeWeekly",
                false,
                true,
                MetricSection::OnDemand,
                false,
                "CW",
            ),
        ],
    }
}

#[derive(Debug, Error)]
#[cfg_attr(target_os = "macos", derive(serde::Serialize, serde::Deserialize))]
pub enum AntigravityError {
    #[error("Start Antigravity or run `agy` and try again.")]
    NotSignedIn,
    #[error("Antigravity sign-in expired. Open Antigravity or run `agy` to refresh.")]
    AuthExpired,
    #[cfg_attr(
        target_os = "macos",
        error("Gemini Keychain access is unavailable in the background. Try `agy usage --json` in Terminal, then refresh UsageDeck.")
    )]
    #[cfg_attr(
        not(target_os = "macos"),
        error("Antigravity credentials could not be read from secure storage.")
    )]
    CredentialStoreUnreadable,
    #[error("Antigravity credentials are invalid. Sign in again in Antigravity or `agy`.")]
    InvalidCredentialData,
    #[error("`agy usage --json` timed out. Refresh UsageDeck to try again.")]
    CliTimedOut,
    #[error("Antigravity usage is temporarily unavailable. Try again shortly.")]
    Unavailable,
}

pub struct AntigravityProvider {
    client: AntigravityClient,
    access_token_cache: AccessTokenCache,
}

impl AntigravityProvider {
    pub fn new(cache_path: PathBuf) -> Result<Self, AntigravityError> {
        Ok(Self {
            client: AntigravityClient::new()?,
            access_token_cache: AccessTokenCache::new(cache_path),
        })
    }

    fn refresh_inner(&self) -> Result<ProviderSnapshot, AntigravityError> {
        #[cfg(target_os = "macos")]
        let cloud = || macos_cloud::refresh(self.access_token_cache.path());
        #[cfg(not(target_os = "macos"))]
        let cloud = || self.refresh_cloud();

        with_cli_usage(cli::read_quotas(), || {
            let local = discover().and_then(|server| {
                local_snapshot(|method| self.client.call_language_server(&server, method))
            });
            with_gemini_fallback(local, cloud)
        })
    }

    fn refresh_cloud(&self) -> Result<ProviderSnapshot, AntigravityError> {
        let keychain = match load_token()? {
            Some(token) => token,
            None => {
                self.access_token_cache.discard();
                return Err(AntigravityError::NotSignedIn);
            }
        };
        let now = Utc::now();
        let cached = self
            .access_token_cache
            .load(keychain.refresh_token.as_deref(), now);
        let (access_tokens, access_is_expired) = access_token_candidates(&keychain, cached, now);

        let mut saw_auth_failure = access_is_expired;
        let mut saw_unavailable = false;
        for access_token in &access_tokens {
            match self.fetch_remote(access_token) {
                Ok(snapshot) => return Ok(snapshot),
                Err(AntigravityError::AuthExpired) => saw_auth_failure = true,
                Err(AntigravityError::Unavailable) => saw_unavailable = true,
                Err(error) => return Err(error),
            }
        }

        let refresh_token = keychain
            .refresh_token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty());
        if let Some(refresh_token) = refresh_token.filter(|_| {
            should_refresh_access_token(saw_auth_failure, !access_tokens.is_empty(), true)
        }) {
            match self.client.refresh_google_token(refresh_token) {
                RefreshOutcome::Refreshed {
                    access_token,
                    expires_in_seconds,
                } => {
                    crate::app_info!("auth:antigravity", "token refresh succeeded");
                    self.access_token_cache.store(
                        &access_token,
                        expires_in_seconds,
                        Some(refresh_token),
                        Utc::now(),
                    );
                    return match self.fetch_remote(&access_token) {
                        Err(AntigravityError::AuthExpired) => {
                            self.access_token_cache.discard();
                            Err(AntigravityError::AuthExpired)
                        }
                        result => result,
                    };
                }
                RefreshOutcome::AuthFailed => {
                    self.access_token_cache.discard();
                    return Err(AntigravityError::AuthExpired);
                }
                RefreshOutcome::Unavailable => return Err(AntigravityError::Unavailable),
            }
        }
        Err(credential_failure(
            saw_auth_failure,
            saw_unavailable,
            !access_tokens.is_empty(),
        ))
    }

    fn fetch_remote(&self, token: &str) -> Result<ProviderSnapshot, AntigravityError> {
        let summary = self.client.cloud_responses(
            QUOTA_SUMMARY_PATH,
            token,
            json!({}),
            CloudUserAgent::Antigravity,
        );
        let mut quotas = cloud_summary(summary)?;
        if !has_quota(&quotas, "geminiPro") {
            match self.client.cloud_code(
                FETCH_MODELS_PATH,
                token,
                json!({}),
                CloudUserAgent::Antigravity,
            ) {
                CloudOutcome::Ok(value) => extend_missing(
                    &mut quotas,
                    build_legacy_quotas(
                        parse_cloud_models(&value),
                        "Google Cloud Code model quotas (fetchAvailableModels)",
                    ),
                ),
                CloudOutcome::AuthFailed if quotas.is_empty() => {
                    return Err(AntigravityError::AuthExpired)
                }
                _ => {}
            }
        }

        let account =
            self.client
                .cloud_code(LOAD_CODE_ASSIST_PATH, token, json!({}), CloudUserAgent::Agy);
        let account = match account {
            CloudOutcome::Ok(value) => Some(value),
            CloudOutcome::AuthFailed if quotas.is_empty() => {
                return Err(AntigravityError::AuthExpired)
            }
            _ => None,
        };
        let plan = account.as_ref().and_then(remote_plan);
        if !has_quota(&quotas, "geminiPro") {
            let project = account
                .as_ref()
                .and_then(|value| value.get("cloudaicompanionProject"))
                .and_then(Value::as_str)
                .filter(|project| !project.trim().is_empty());
            let body = project
                .map(|project| json!({"project": project}))
                .unwrap_or_else(|| json!({}));
            let mut quota =
                self.client
                    .cloud_code(RETRIEVE_QUOTA_PATH, token, body, CloudUserAgent::Agy);
            if matches!(quota, CloudOutcome::Unavailable) && project.is_some() {
                quota = self.client.cloud_code(
                    RETRIEVE_QUOTA_PATH,
                    token,
                    json!({}),
                    CloudUserAgent::Agy,
                );
            }
            match quota {
                CloudOutcome::Ok(value) => extend_missing(
                    &mut quotas,
                    build_legacy_quotas(
                        parse_quota_buckets(&value),
                        "Google Cloud Code model quotas (retrieveUserQuota)",
                    ),
                ),
                CloudOutcome::AuthFailed if quotas.is_empty() => {
                    return Err(AntigravityError::AuthExpired)
                }
                _ => {}
            }
        }
        if quotas.is_empty() {
            Err(AntigravityError::Unavailable)
        } else {
            Ok(snapshot(plan, quotas))
        }
    }
}

/// The credential store is only read because the CLI did not answer. When that read is denied
/// after a CLI timeout, report the timeout; other fallback errors carry their own evidence.
fn with_cli_usage(
    cli: CliUsage,
    fallback: impl FnOnce() -> Result<ProviderSnapshot, AntigravityError>,
) -> Result<ProviderSnapshot, AntigravityError> {
    match cli {
        CliUsage::Measured(quotas) => with_gemini_fallback(Some(snapshot(None, quotas)), fallback),
        CliUsage::TimedOut => fallback().map_err(|error| match error {
            AntigravityError::CredentialStoreUnreadable => AntigravityError::CliTimedOut,
            error => error,
        }),
        CliUsage::Unavailable => fallback(),
    }
}

/// CLI, IDE and keychain logins may belong to different accounts. Select a whole snapshot;
/// only requests to one language server or made with one access token can combine windows.
fn with_gemini_fallback(
    primary: Option<ProviderSnapshot>,
    fallback: impl FnOnce() -> Result<ProviderSnapshot, AntigravityError>,
) -> Result<ProviderSnapshot, AntigravityError> {
    let Some(primary) = primary else {
        return fallback();
    };
    let measured = gemini_window_count(&primary.quotas);
    if measured == 2 {
        return Ok(primary);
    }
    match fallback() {
        Ok(next) if gemini_window_count(&next.quotas) > measured => Ok(next),
        _ => Ok(primary),
    }
}

fn has_quota(quotas: &[QuotaWindow], id: &str) -> bool {
    quotas.iter().any(|quota| quota.id == id)
}

fn gemini_window_count(quotas: &[QuotaWindow]) -> usize {
    usize::from(has_quota(quotas, "geminiPro")) + usize::from(has_quota(quotas, "geminiWeekly"))
}

fn extend_missing(quotas: &mut Vec<QuotaWindow>, additional: Vec<QuotaWindow>) {
    for quota in additional {
        if !has_quota(quotas, &quota.id) {
            quotas.push(quota);
        }
    }
}

fn local_snapshot(mut call: impl FnMut(&str) -> Option<Value>) -> Option<ProviderSnapshot> {
    let mut quotas = call("RetrieveUserQuotaSummary")
        .and_then(|value| {
            parse_quota_summary(
                &value,
                "Antigravity language server (RetrieveUserQuotaSummary)",
            )
        })
        .unwrap_or_default();
    let status = call("GetUserStatus");
    let (plan, configs) = status
        .as_ref()
        .and_then(parse_user_status)
        .unwrap_or_default();
    if !has_quota(&quotas, "geminiPro") {
        extend_missing(
            &mut quotas,
            build_legacy_quotas(
                configs,
                "Antigravity language server model quotas (GetUserStatus)",
            ),
        );
    }
    if !has_quota(&quotas, "geminiPro") {
        if let Some(configs) = call("GetCommandModelConfigs")
            .as_ref()
            .and_then(parse_command_model_configs)
        {
            extend_missing(
                &mut quotas,
                build_legacy_quotas(
                    configs,
                    "Antigravity language server model quotas (GetCommandModelConfigs)",
                ),
            );
        }
    }
    (!quotas.is_empty()).then(|| snapshot(plan, quotas))
}

fn cloud_summary(
    responses: impl Iterator<Item = CloudOutcome>,
) -> Result<Vec<QuotaWindow>, AntigravityError> {
    let mut quotas = Vec::new();
    let mut auth_failed = false;
    let mut authenticated_response = false;
    for (index, response) in responses.enumerate() {
        match response {
            CloudOutcome::Ok(value) => {
                authenticated_response = true;
                let source = if index == 0 {
                    "Google Cloud Code daily quota summary"
                } else {
                    "Google Cloud Code quota summary"
                };
                if let Some(mut windows) = parse_quota_summary(&value, source) {
                    // After a partial daily summary the alternate host can return placeholder
                    // Gemini buckets at 100% remaining with no real reset.
                    if index > 0 && !quotas.is_empty() {
                        windows.retain(|quota| {
                            !matches!(quota.id.as_str(), "geminiPro" | "geminiWeekly")
                                || quota.used_percent > 0.0
                                || quota.resets_at.is_some()
                        });
                    }
                    extend_missing(&mut quotas, windows);
                    if gemini_window_count(&quotas) == 2 {
                        break;
                    }
                }
            }
            CloudOutcome::AuthFailed => auth_failed = true,
            CloudOutcome::Unavailable => {}
        }
    }
    if auth_failed && !authenticated_response {
        Err(AntigravityError::AuthExpired)
    } else {
        Ok(quotas)
    }
}

fn access_token_candidates(
    source: &auth::AntigravityToken,
    cached: Option<String>,
    now: chrono::DateTime<Utc>,
) -> (Vec<String>, bool) {
    let access_is_expired = source.access_token.as_ref().is_some_and(|_| {
        source
            .expiry
            .is_some_and(|expiry| expiry <= now + chrono::Duration::seconds(60))
    });
    let mut candidates = Vec::new();
    if !access_is_expired {
        if let Some(access_token) = source
            .access_token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty())
        {
            candidates.push(access_token.to_owned());
        }
    }
    if let Some(cached) = cached.filter(|token| !token.trim().is_empty()) {
        if !candidates.iter().any(|token| token == &cached) {
            candidates.push(cached);
        }
    }
    (candidates, access_is_expired)
}

fn should_refresh_access_token(
    saw_auth_failure: bool,
    has_access_candidate: bool,
    has_refresh_token: bool,
) -> bool {
    has_refresh_token && (saw_auth_failure || !has_access_candidate)
}

fn credential_failure(
    saw_auth_failure: bool,
    saw_unavailable: bool,
    tried_access_token: bool,
) -> AntigravityError {
    if saw_auth_failure {
        AntigravityError::AuthExpired
    } else if saw_unavailable || tried_access_token {
        AntigravityError::Unavailable
    } else {
        AntigravityError::NotSignedIn
    }
}

fn remote_plan(value: &Value) -> Option<String> {
    let raw = value
        .pointer("/paidTier/name")
        .or_else(|| value.pointer("/currentTier/name"))
        .and_then(Value::as_str)?;
    for tier in ["Ultra", "Pro", "Free"] {
        if raw
            .to_ascii_lowercase()
            .contains(&tier.to_ascii_lowercase())
        {
            return Some(tier.into());
        }
    }
    Some(raw.into())
}

fn snapshot(plan: Option<String>, mut quotas: Vec<QuotaWindow>) -> ProviderSnapshot {
    quotas.sort_by_key(mapper::quota_order);
    let missing = match (
        has_quota(&quotas, "geminiPro"),
        has_quota(&quotas, "geminiWeekly"),
    ) {
        (false, false) => Some("session and weekly quotas"),
        (false, true) => Some("session quota"),
        (true, false) => Some("weekly quota"),
        (true, true) => None,
    };
    let warnings = missing
        .into_iter()
        .map(|window| {
            let sources: std::collections::BTreeSet<_> = quotas
                .iter()
                .filter_map(|quota| quota.source_note.as_deref())
                .collect();
            let sources = sources.into_iter().collect::<Vec<_>>().join(" and ");
            let mut warning =
                format!("Gemini {window} unavailable. Measured quotas came from {sources}.");
            if !has_quota(&quotas, "geminiWeekly") {
                warning.push_str(" A weekly reading requires a separate Gemini weekly bucket.");
            }
            warning
        })
        .collect();
    ProviderSnapshot {
        provider_id: "antigravity".into(),
        plan,
        quotas,
        value_metrics: Vec::new(),
        status_metrics: Vec::new(),
        notices: Vec::new(),
        usage: UsageHistory::default(),
        warnings,
        refreshed_at: Utc::now(),
    }
}

fn has_refresh_source(
    has_credentials: bool,
    local_server_available: impl FnOnce() -> bool,
) -> bool {
    has_credentials || local_server_available()
}

impl crate::providers::UsageProvider for AntigravityProvider {
    fn definition(&self) -> ProviderDefinition {
        definition()
    }

    fn has_local_credentials(&self) -> bool {
        has_refresh_source(auth::has_local_credentials(), || discover().is_some())
    }

    fn refresh(&self) -> Result<ProviderSnapshot, crate::providers::ProviderError> {
        self.refresh_inner().map_err(|error| {
            use crate::models::ProviderErrorKind as Kind;

            let kind = match error {
                AntigravityError::NotSignedIn
                | AntigravityError::AuthExpired
                | AntigravityError::InvalidCredentialData => Kind::Authentication,
                AntigravityError::CredentialStoreUnreadable => Kind::CredentialStorage,
                AntigravityError::CliTimedOut | AntigravityError::Unavailable => Kind::Network,
            };
            crate::providers::ProviderError::from_display(kind, error)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use chrono::{Duration, TimeZone, Utc};

    use super::{
        access_token_candidates, auth::AntigravityToken, credential_failure, has_refresh_source,
        should_refresh_access_token, AntigravityError,
    };

    #[test]
    fn missing_user_status_does_not_suppress_command_models_or_overwrite_summary() {
        for status in [
            None,
            Some(serde_json::json!({"userStatus":{"userTier":{"name":"Google AI Pro"}}})),
        ] {
            let result = super::local_snapshot(|method| match method {
                "RetrieveUserQuotaSummary" => Some(serde_json::json!({"groups":[{"buckets":[
                    {"bucketId":"gemini-weekly","remainingFraction":0.4,"resetTime":"2026-12-10T03:00:00Z"}
                ]}]})),
                "GetUserStatus" => status.clone(),
                "GetCommandModelConfigs" => Some(serde_json::json!({"clientModelConfigs":[
                    {"label":"Gemini Flash","quotaInfo":{"remainingFraction":0.8,"resetTime":"2026-12-03T08:00:00Z"}}
                ]})),
                _ => panic!("unexpected method {method}"),
            }).unwrap();
            assert_eq!(result.plan.is_some(), status.is_some());
            if status.is_some() {
                assert_eq!(result.plan.as_deref(), Some("Pro"));
            }
            let session = result.quotas.iter().find(|q| q.id == "geminiPro").unwrap();
            let weekly = result
                .quotas
                .iter()
                .find(|q| q.id == "geminiWeekly")
                .unwrap();
            assert_eq!(session.used_percent, 20.0);
            assert_eq!(weekly.used_percent, 60.0);
            assert_eq!(
                session.resets_at.unwrap().to_rfc3339(),
                "2026-12-03T08:00:00+00:00"
            );
            assert_eq!(
                weekly.resets_at.unwrap().to_rfc3339(),
                "2026-12-10T03:00:00+00:00"
            );
            assert!(session
                .source_note
                .as_deref()
                .unwrap()
                .contains("GetCommandModelConfigs"));
            assert!(weekly
                .source_note
                .as_deref()
                .unwrap()
                .contains("RetrieveUserQuotaSummary"));
            assert!(result.warnings.is_empty());
        }
    }

    #[test]
    fn an_authenticated_empty_summary_allows_legacy_fallback_when_another_host_rejects_the_token() {
        let responses = [
            super::CloudOutcome::Ok(serde_json::json!({"groups": []})),
            super::CloudOutcome::AuthFailed,
        ];
        assert!(super::cloud_summary(responses.into_iter())
            .unwrap()
            .is_empty());
        assert!(matches!(
            super::cloud_summary([super::CloudOutcome::AuthFailed].into_iter()),
            Err(AntigravityError::AuthExpired)
        ));
    }

    #[test]
    fn alternate_resetless_full_placeholder_cannot_mask_a_missing_gemini_window() {
        let first = serde_json::json!({"groups":[{"buckets":[{"bucketId":"3p-5h","remainingFraction":1}]}]});
        let second = serde_json::json!({"groups":[{"buckets":[
            {"bucketId":"gemini-weekly","remainingFraction":1,"resetTime":"1970-01-01T00:00:00Z"},
            {"bucketId":"gemini-5h","remainingFraction":0.996}
        ]}]});
        let quotas =
            super::cloud_summary([first, second].into_iter().map(super::CloudOutcome::Ok)).unwrap();
        let snapshot = super::snapshot(None, quotas);
        let [session, claude] = snapshot.quotas.as_slice() else {
            panic!("expected the measured Gemini session and third-party quota");
        };
        assert_eq!(session.id, "geminiPro");
        assert!((session.used_percent - 0.4).abs() < 1e-10);
        assert_eq!(claude.id, "claude");
        assert!(snapshot.warnings[0].contains("Gemini weekly quota unavailable"));
    }

    #[test]
    fn independent_logins_select_whole_snapshots_and_preserve_partial_data_on_failure() {
        let snapshot = |ids: &[&str], source| {
            let buckets: Vec<_> = ids
                .iter()
                .map(|id| serde_json::json!({"bucketId":id, "remainingFraction":0.75}))
                .collect();
            super::snapshot(
                None,
                super::parse_quota_summary(
                    &serde_json::json!({"groups":[{"buckets":buckets}]}),
                    source,
                )
                .unwrap(),
            )
        };
        let partial = || snapshot(&["gemini-5h", "3p-5h"], "test CLI");
        let complete = || snapshot(&["gemini-weekly", "gemini-5h"], "test IDE");
        let selected = super::with_gemini_fallback(Some(partial()), || Ok(complete())).unwrap();
        assert_eq!(selected.quotas, complete().quotas);
        assert!(selected.warnings.is_empty());
        let retained =
            super::with_gemini_fallback(Some(partial()), || Err(AntigravityError::NotSignedIn))
                .unwrap();
        assert_eq!(retained.quotas.len(), 2);
        assert!(retained.warnings[0].contains("Gemini weekly quota unavailable"));
        assert!(retained.warnings[0].contains("test CLI"));
        let selected = super::with_gemini_fallback(Some(complete()), || {
            panic!("complete snapshots need no fallback")
        })
        .unwrap();
        assert_eq!(selected.quotas.len(), 2);
    }

    #[test]
    fn cli_timeout_replaces_only_an_unreadable_credential_store() {
        use super::{with_cli_usage, CliUsage};

        let after = |cli, error| with_cli_usage(cli, || Err(error)).unwrap_err();
        assert!(matches!(
            after(
                CliUsage::TimedOut,
                AntigravityError::CredentialStoreUnreadable
            ),
            AntigravityError::CliTimedOut
        ));
        assert!(matches!(
            after(
                CliUsage::Unavailable,
                AntigravityError::CredentialStoreUnreadable
            ),
            AntigravityError::CredentialStoreUnreadable
        ));
        assert!(matches!(
            after(CliUsage::TimedOut, AntigravityError::AuthExpired),
            AntigravityError::AuthExpired
        ));

        let recovered = with_cli_usage(CliUsage::TimedOut, || Ok(super::snapshot(None, vec![])));
        assert!(recovered.is_ok());
    }

    #[test]
    fn gemini_session_shows_its_reported_reset_at_zero_usage() {
        let definition = super::definition();
        let session = definition
            .metrics
            .iter()
            .find(|metric| metric.id == "antigravity.geminiPro")
            .unwrap();
        assert!(!session.source.session_window());
    }

    #[test]
    fn keychain_access_token_precedes_a_distinct_cached_token() {
        let now = Utc.with_ymd_and_hms(2026, 7, 18, 12, 0, 0).unwrap();
        let source = AntigravityToken {
            access_token: Some("keychain-access".into()),
            refresh_token: Some("refresh".into()),
            expiry: Some(now + Duration::hours(1)),
        };

        let (candidates, expired) =
            access_token_candidates(&source, Some("cached-access".into()), now);
        assert_eq!(candidates, ["keychain-access", "cached-access"]);
        assert!(!expired);

        let (deduplicated, _) =
            access_token_candidates(&source, Some("keychain-access".into()), now);
        assert_eq!(deduplicated, ["keychain-access"]);
    }

    #[test]
    fn expiring_keychain_tokens_are_skipped_but_count_as_auth_evidence() {
        let now = Utc.with_ymd_and_hms(2026, 7, 18, 12, 0, 0).unwrap();
        let source = AntigravityToken {
            access_token: Some("expiring".into()),
            refresh_token: Some("refresh".into()),
            expiry: Some(now + Duration::seconds(30)),
        };

        let (candidates, expired) = access_token_candidates(&source, None, now);
        assert!(candidates.is_empty());
        assert!(expired);
    }

    #[test]
    fn refresh_and_terminal_error_decisions_preserve_auth_network_distinction() {
        assert!(!should_refresh_access_token(false, true, true));
        assert!(should_refresh_access_token(true, true, true));
        assert!(should_refresh_access_token(false, false, true));
        assert!(!should_refresh_access_token(true, true, false));

        assert!(matches!(
            credential_failure(true, false, true),
            AntigravityError::AuthExpired
        ));
        assert!(matches!(
            credential_failure(false, true, true),
            AntigravityError::Unavailable
        ));
        assert!(matches!(
            credential_failure(false, false, false),
            AntigravityError::NotSignedIn
        ));
    }

    #[test]
    fn running_language_server_is_a_refresh_source_without_credentials() {
        assert!(has_refresh_source(false, || true));
        assert!(!has_refresh_source(false, || false));
    }

    #[test]
    fn credentials_skip_language_server_discovery() {
        let discovery_called = Cell::new(false);

        assert!(has_refresh_source(true, || {
            discovery_called.set(true);
            false
        }));
        assert!(!discovery_called.get());
    }
}
