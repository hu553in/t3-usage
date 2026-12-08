use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::value::RawValue;

fn deserialize_nullable_finite_f64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<f64>, D::Error> {
    let value = Option::<f64>::deserialize(deserializer)?;
    if let Some(num) = value
        && !num.is_finite()
    {
        return Err(serde::de::Error::custom("expected a finite number"));
    }
    Ok(value)
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "_tag")]
pub(crate) enum RpcCauseReason {
    Fail {
        error: serde_json::Value,
    },
    Die {
        defect: serde_json::Value,
    },
    Interrupt {
        #[serde(
            rename = "fiberId",
            deserialize_with = "deserialize_nullable_finite_f64"
        )]
        _fiber_id: Option<f64>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "_tag")]
pub(crate) enum RpcExit {
    Success { value: serde_json::Value },
    Failure { cause: Vec<RpcCauseReason> },
}

impl RpcExit {
    pub(crate) fn is_valid_refresh_exit(&self) -> bool {
        match self {
            Self::Success { value } => {
                value.is_object()
                    && serde_json::from_value::<ProvidersPayload>(value.clone()).is_ok()
            }
            Self::Failure { .. } => true,
        }
    }

    pub(crate) fn is_valid_stream_exit(&self) -> bool {
        match self {
            Self::Success { value } => value.is_null(),
            Self::Failure { .. } => true,
        }
    }
}

#[derive(Debug)]
pub(crate) enum RpcMessage {
    Chunk {
        request_id: String,
        values: Vec<Box<RawValue>>,
    },
    Exit {
        request_id: String,
        exit: Option<RpcExit>,
    },
    Pong,
    Defect,
    Other,
}

#[derive(Deserialize)]
struct RawRpcMessage {
    #[serde(rename = "_tag")]
    tag: String,
    #[serde(default, rename = "requestId")]
    request_id: Option<Box<RawValue>>,
    #[serde(default)]
    values: Option<Box<RawValue>>,
    #[serde(default)]
    exit: Option<Box<RawValue>>,
}

impl<'de> Deserialize<'de> for RpcMessage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawRpcMessage::deserialize(deserializer)?;
        let parse_request_id = |field: Option<Box<RawValue>>| -> Result<String, D::Error> {
            field
                .ok_or_else(|| serde::de::Error::missing_field("requestId"))
                .and_then(|v| {
                    serde_json::from_str::<String>(v.get()).map_err(serde::de::Error::custom)
                })
        };
        match raw.tag.as_str() {
            "Chunk" => {
                let request_id = parse_request_id(raw.request_id)?;
                let values = raw
                    .values
                    .ok_or_else(|| serde::de::Error::missing_field("values"))
                    .and_then(|v| {
                        serde_json::from_str::<Vec<Box<RawValue>>>(v.get())
                            .map_err(serde::de::Error::custom)
                    })?;
                Ok(Self::Chunk { request_id, values })
            }
            "Exit" => {
                let request_id = parse_request_id(raw.request_id)?;
                let exit = raw
                    .exit
                    .and_then(|v| serde_json::from_str::<RpcExit>(v.get()).ok());
                Ok(Self::Exit { request_id, exit })
            }
            "Pong" => Ok(Self::Pong),
            "Defect" => Ok(Self::Defect),
            _ => Ok(Self::Other),
        }
    }
}

#[derive(Debug)]
pub(crate) enum ServerConfigStreamEvent {
    Snapshot { config: ServerConfigSnapshot },
    ProviderStatuses { payload: ProvidersPayload },
    ProviderStatusDeltas { payload: ProvidersPayload },
    UsageLimitSourcesUpdated { payload: UsageLimitSourcesPayload },
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum RawServerConfigStreamEvent {
    #[serde(rename = "snapshot")]
    Snapshot {
        version: u64,
        config: ServerConfigSnapshot,
    },
    #[serde(rename = "providerStatuses")]
    ProviderStatuses {
        version: u64,
        payload: ProvidersPayload,
    },
    #[serde(rename = "providerStatusDeltas")]
    ProviderStatusDeltas {
        version: u64,
        payload: ProvidersPayload,
    },
    #[serde(rename = "usageLimitSourcesUpdated")]
    UsageLimitSourcesUpdated {
        version: u64,
        payload: UsageLimitSourcesPayload,
    },
    #[serde(other)]
    Other,
}

impl<'de> Deserialize<'de> for ServerConfigStreamEvent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let ensure_v1 = |version: u64| -> Result<(), D::Error> {
            if version == 1 {
                Ok(())
            } else {
                Err(serde::de::Error::custom(format!(
                    "unsupported stream event version: {version}"
                )))
            }
        };
        match RawServerConfigStreamEvent::deserialize(deserializer)? {
            RawServerConfigStreamEvent::Snapshot { version, config } => {
                ensure_v1(version)?;
                Ok(Self::Snapshot { config })
            }
            RawServerConfigStreamEvent::ProviderStatuses { version, payload } => {
                ensure_v1(version)?;
                Ok(Self::ProviderStatuses { payload })
            }
            RawServerConfigStreamEvent::ProviderStatusDeltas { version, payload } => {
                ensure_v1(version)?;
                Ok(Self::ProviderStatusDeltas { payload })
            }
            RawServerConfigStreamEvent::UsageLimitSourcesUpdated { version, payload } => {
                ensure_v1(version)?;
                Ok(Self::UsageLimitSourcesUpdated { payload })
            }
            RawServerConfigStreamEvent::Other => Ok(Self::Other),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ServerConfigSnapshot {
    providers: Vec<ServerProvider>,
    #[serde(default, rename = "usageLimitSources")]
    usage_limit_sources: Option<Vec<UsageLimitSource>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ProvidersPayload {
    providers: Vec<ServerProvider>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct UsageLimitSourcesPayload {
    sources: Vec<UsageLimitSource>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ServerProvider {
    #[serde(rename = "instanceId")]
    instance_id: String,
    driver: String,
    #[serde(default, rename = "displayName")]
    display_name: Option<String>,
    enabled: bool,
    installed: bool,
    status: String,
    #[serde(default)]
    auth: Option<ProviderAuth>,
    #[serde(default, rename = "usageLimits")]
    usage_limits: Option<UsageLimits>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct ProviderAuth {
    #[serde(default)]
    email: Option<String>,
    #[serde(default, rename = "workspaceId")]
    workspace_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct UsageLimits {
    #[serde(rename = "checkedAt")]
    checked_at: String,
    windows: Vec<UsageWindow>,
    #[serde(default, rename = "credentialFingerprint")]
    credential_fingerprint: Option<String>,
    #[serde(default, rename = "resetCredits")]
    reset_credits: Option<ResetCredits>,
    #[serde(default)]
    unavailable: Option<UsageUnavailable>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct UsageWindow {
    label: String,
    #[serde(rename = "usedPercent")]
    used_percent: f64,
    #[serde(default, rename = "resetsAt")]
    resets_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct ResetCredits {
    #[serde(rename = "availableCount")]
    available_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct UsageUnavailable {
    reason: String,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum UsageLimitSource {
    CliProxy(CliProxySource),
    Http(HttpSource),
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct CliProxySource {
    id: String,
    label: String,
    #[serde(default)]
    endpoint: Option<String>,
    accounts: Vec<UsageLimitSourceAccount>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct HttpSource {
    id: String,
    label: String,
    endpoint: Option<String>,
    checked_at: String,
    quota_accounts: Vec<HttpQuotaAccount>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawHttpSource {
    id: String,
    label: String,
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default, rename = "checkedAt")]
    checked_at: String,
    #[serde(default, rename = "quotaAccounts")]
    quota_accounts: Option<Vec<HttpQuotaAccount>>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
enum RawUsageLimitSource {
    #[serde(rename = "cliproxy")]
    CliProxy(CliProxySource),
    #[serde(rename = "http")]
    Http(RawHttpSource),
    #[serde(other)]
    Unsupported,
}

impl<'de> Deserialize<'de> for UsageLimitSource {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match RawUsageLimitSource::deserialize(deserializer)? {
            RawUsageLimitSource::CliProxy(src) => Ok(Self::CliProxy(src)),
            RawUsageLimitSource::Http(raw) => {
                let quota_accounts = match raw.quota_accounts {
                    Some(accounts) => accounts,
                    None if non_empty(raw.error.as_deref()).is_some() => Vec::new(),
                    None => return Err(serde::de::Error::missing_field("quotaAccounts")),
                };
                Ok(Self::Http(HttpSource {
                    id: raw.id,
                    label: raw.label,
                    endpoint: raw.endpoint,
                    checked_at: raw.checked_at,
                    quota_accounts,
                    error: raw.error,
                }))
            }
            RawUsageLimitSource::Unsupported => Ok(Self::Unsupported),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct UsageLimitSourceAccount {
    id: String,
    driver: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default, rename = "workspaceId")]
    workspace_id: Option<String>,
    #[serde(rename = "usageLimits")]
    usage_limits: UsageLimits,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct HttpQuotaAccount {
    id: String,
    label: String,
    windows: Vec<UsageWindow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsageRow {
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) reset: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UsageSection {
    pub(crate) title: String,
    pub(crate) updated: Option<String>,
    pub(crate) rows: Vec<UsageRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UsageView {
    Empty(&'static str),
    Sections(Vec<UsageSection>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct UsageState {
    pub(crate) received_snapshot: bool,
    providers: Vec<ServerProvider>,
    sources: Vec<UsageLimitSource>,
}

impl UsageState {
    pub(crate) fn apply_event(&mut self, event: ServerConfigStreamEvent) -> bool {
        match event {
            ServerConfigStreamEvent::Snapshot { config } => {
                let mut changed = !self.received_snapshot || self.providers != config.providers;
                self.received_snapshot = true;
                self.providers = config.providers;
                if let Some(sources) = config.usage_limit_sources
                    && self.sources != sources
                {
                    self.sources = sources;
                    changed = true;
                }
                changed
            }
            ServerConfigStreamEvent::ProviderStatuses { payload }
            | ServerConfigStreamEvent::ProviderStatusDeltas { payload } => {
                if self.providers == payload.providers {
                    return false;
                }
                self.providers = payload.providers;
                true
            }
            ServerConfigStreamEvent::UsageLimitSourcesUpdated { payload } => {
                if self.sources == payload.sources {
                    return false;
                }
                self.sources = payload.sources;
                true
            }
            ServerConfigStreamEvent::Other => false,
        }
    }

    pub(crate) fn view(&self, now: Timestamp) -> UsageView {
        if !self.received_snapshot {
            return UsageView::Empty("No usage data received yet.");
        }
        let workspace_index = build_workspace_index(self);
        let entries = collect_entries(self, &workspace_index);
        if entries.is_empty() {
            return UsageView::Empty("No usage limits reported.");
        }

        let mut driver_counts: HashMap<&str, usize> = HashMap::new();
        for entry in &entries {
            if let Some(driver) = entry.driver.as_deref() {
                *driver_counts.entry(driver).or_default() += 1;
            }
        }

        let mut titles: Vec<String> = entries
            .iter()
            .map(|entry| entry.title(&driver_counts))
            .collect();
        disambiguate_labels(&entries, &mut titles, UsageEntry::disambiguator);

        let sections = entries
            .iter()
            .zip(titles)
            .map(|(entry, title)| {
                let mut rows: Vec<UsageRow> = entry
                    .windows
                    .iter()
                    .map(|window| UsageRow {
                        label: window.label.trim().to_ascii_lowercase(),
                        value: format!("{}% left", remaining_percent(window.used_percent)),
                        reset: window
                            .resets_at
                            .as_deref()
                            .and_then(|ts| format_reset(ts, now)),
                    })
                    .collect();
                if let Some((count, _)) = &entry.reset_credits
                    && *count > 0
                {
                    rows.push(UsageRow {
                        label: "resets".to_owned(),
                        value: count.to_string(),
                        reset: None,
                    });
                }
                UsageSection {
                    title,
                    updated: entry.checked_at().map(|ts| format_updated(ts, now)),
                    rows,
                }
            })
            .collect();

        UsageView::Sections(sections)
    }

    pub(crate) fn probe_error(&self) -> Option<String> {
        let workspace_index = build_workspace_index(self);
        let working_keys: HashSet<EntryKey> = collect_entries(self, &workspace_index)
            .into_iter()
            .map(|entry| entry.key)
            .collect();

        let mut failures: Vec<ProbeFailure> = Vec::new();
        let mut seen: HashSet<(ErrorOrigin, String)> = HashSet::new();
        let mut push_failure =
            |origin: ErrorOrigin,
             label: String,
             message: String,
             disambiguators: [Option<String>; 4]| {
                if seen.insert((origin, message.clone())) {
                    failures.push(ProbeFailure {
                        label,
                        message,
                        disambiguators,
                    });
                }
            };

        for provider in active_providers(&self.providers) {
            if let Some(limits) = &provider.usage_limits
                && let Some(unavail) = &limits.unavailable
                && unavail.reason == "probeFailed"
            {
                let key = provider_key(provider, &workspace_index);
                if !working_keys.contains(&key) {
                    let driver = driver_label(&provider.driver);
                    let name = non_empty(provider.display_name.as_deref())
                        .unwrap_or(&driver)
                        .to_owned();
                    let msg = non_empty(unavail.message.as_deref())
                        .unwrap_or("Could not read limits.")
                        .to_owned();
                    push_failure(
                        ErrorOrigin::Provider(provider.instance_id.clone()),
                        name,
                        msg,
                        [
                            non_empty(provider.auth.as_ref().and_then(|a| a.email.as_deref()))
                                .map(str::to_owned),
                            non_empty(
                                provider
                                    .auth
                                    .as_ref()
                                    .and_then(|a| a.workspace_id.as_deref()),
                            )
                            .map(str::to_owned),
                            non_empty(Some(&driver)).map(str::to_owned),
                            non_empty(Some(&provider.instance_id)).map(str::to_owned),
                        ],
                    );
                }
            }
        }

        for source in &self.sources {
            match source {
                UsageLimitSource::CliProxy(source) => {
                    let source_name =
                        non_empty(Some(&source.label)).or_else(|| non_empty(Some(&source.id)));
                    if let Some(err) = non_empty(source.error.as_deref()) {
                        push_failure(
                            ErrorOrigin::Source(source.id.clone()),
                            source_name.unwrap_or("").to_owned(),
                            err.to_owned(),
                            [
                                non_empty(Some(&source.id)).map(str::to_owned),
                                non_empty(source.endpoint.as_deref()).map(str::to_owned),
                                None,
                                None,
                            ],
                        );
                    }
                    for account in &source.accounts {
                        if let Some(unavail) = &account.usage_limits.unavailable
                            && unavail.reason == "probeFailed"
                        {
                            let key = source_account_key(source, account, &workspace_index);
                            if !working_keys.contains(&key) {
                                let driver = driver_label(&account.driver);
                                let mut parts: Vec<&str> = Vec::new();
                                if let Some(name) = source_name {
                                    parts.push(name);
                                }
                                parts.push(&driver);
                                if let Some(who) = non_empty(account.email.as_deref())
                                    .or_else(|| non_empty(Some(strip_json_suffix(&account.id))))
                                {
                                    parts.push(who);
                                }
                                if let Some(ws) = non_empty(account.workspace_id.as_deref()) {
                                    parts.push(ws);
                                }
                                let msg = non_empty(unavail.message.as_deref())
                                    .unwrap_or("Could not read limits.")
                                    .to_owned();
                                push_failure(
                                    ErrorOrigin::SourceAccount {
                                        source_id: source.id.clone(),
                                        driver: account.driver.clone(),
                                        account_id: account.id.clone(),
                                        workspace_id: non_empty(account.workspace_id.as_deref())
                                            .map(str::to_owned),
                                    },
                                    parts.join(" · "),
                                    msg,
                                    [
                                        non_empty(account.workspace_id.as_deref())
                                            .map(str::to_owned),
                                        non_empty(Some(&source.id)).map(str::to_owned),
                                        non_empty(Some(&account.id)).map(str::to_owned),
                                        non_empty(source.endpoint.as_deref()).map(str::to_owned),
                                    ],
                                );
                            }
                        }
                    }
                }
                UsageLimitSource::Http(source) => {
                    let source_name =
                        non_empty(Some(&source.label)).or_else(|| non_empty(Some(&source.id)));
                    if let Some(err) = non_empty(source.error.as_deref()) {
                        push_failure(
                            ErrorOrigin::Source(source.id.clone()),
                            source_name.unwrap_or("").to_owned(),
                            err.to_owned(),
                            [
                                non_empty(Some(&source.id)).map(str::to_owned),
                                non_empty(source.endpoint.as_deref()).map(str::to_owned),
                                None,
                                None,
                            ],
                        );
                    }
                }
                UsageLimitSource::Unsupported => {}
            }
        }

        if failures.is_empty() {
            return None;
        }
        let mut labels: Vec<String> = failures.iter().map(|f| f.label.clone()).collect();
        disambiguate_labels(&failures, &mut labels, |failure, step| {
            failure
                .disambiguators
                .get(step)
                .and_then(|opt| non_empty(opt.as_deref()))
        });
        let lines: Vec<String> = labels
            .into_iter()
            .zip(failures)
            .map(|(label, failure)| {
                if label.is_empty() {
                    failure.message
                } else {
                    format!("{label}: {}", failure.message)
                }
            })
            .collect();
        Some(lines.join("\n"))
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
enum ErrorOrigin {
    Provider(String),
    Source(String),
    SourceAccount {
        source_id: String,
        driver: String,
        account_id: String,
        workspace_id: Option<String>,
    },
}

struct ProbeFailure {
    label: String,
    message: String,
    disambiguators: [Option<String>; 4],
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum BaseIdentity {
    Email { driver: String, email: String },
    Credential { driver: String, fingerprint: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum AccountIdentity {
    Scoped {
        base: BaseIdentity,
        workspace: String,
    },
    Unscoped(BaseIdentity),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SourceScope {
    Endpoint(String),
    SourceId(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum EntryKey {
    Identity(AccountIdentity),
    Provider(String),
    Http {
        source_id: String,
        account_id: String,
    },
    SourceAccount {
        driver: String,
        scope: SourceScope,
        account_id: String,
        workspace_id: Option<String>,
    },
}

struct UsageEntry {
    key: EntryKey,
    driver: Option<String>,
    display_name: Option<String>,
    email: Option<String>,
    workspace_id: Option<String>,
    source_label: Option<String>,
    source_id: Option<String>,
    fallback_id: String,
    windows_checked_at: Option<String>,
    windows: Vec<UsageWindow>,
    reset_credits: Option<(u64, String)>,
}

impl UsageEntry {
    fn title(&self, driver_counts: &HashMap<&str, usize>) -> String {
        let Some(driver) = self.driver.as_deref() else {
            return non_empty(self.display_name.as_deref())
                .or_else(|| non_empty(Some(&self.fallback_id)))
                .or_else(|| non_empty(self.source_label.as_deref()))
                .or_else(|| non_empty(self.source_id.as_deref()))
                .unwrap_or("quota")
                .to_owned();
        };
        let base = driver_label(driver);
        let multiple = driver_counts.get(driver).copied().unwrap_or(0) > 1;
        if !multiple {
            return base;
        }
        if let Some(email) = non_empty(self.email.as_deref()) {
            return format!("{base} · {email}");
        }
        if let Some(display) =
            non_empty(self.display_name.as_deref()).filter(|s| !s.eq_ignore_ascii_case(&base))
        {
            return format!("{base} · {display}");
        }
        if let Some(fallback) =
            non_empty(Some(&self.fallback_id)).filter(|s| !s.eq_ignore_ascii_case(&base))
        {
            return format!("{base} · {fallback}");
        }
        base
    }

    fn disambiguator(&self, step: usize) -> Option<&str> {
        match step {
            0 => non_empty(self.workspace_id.as_deref()),
            1 => non_empty(self.source_label.as_deref()),
            2 => non_empty(self.source_id.as_deref()),
            3 => non_empty(Some(&self.fallback_id)),
            _ => None,
        }
    }

    fn checked_at(&self) -> Option<Timestamp> {
        let win_ts = self
            .windows_checked_at
            .as_deref()
            .and_then(|s| s.parse::<Timestamp>().ok());
        let credit_ts = self
            .reset_credits
            .as_ref()
            .filter(|(count, _)| *count > 0)
            .and_then(|(_, s)| s.parse::<Timestamp>().ok());
        match (win_ts, credit_ts) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

fn disambiguate_labels<T>(
    items: &[T],
    labels: &mut [String],
    get: impl Fn(&T, usize) -> Option<&str>,
) {
    let mut used = vec![[false; 4]; items.len()];
    run_disambiguation(items, labels, &mut used, true, &get);
    run_disambiguation(items, labels, &mut used, false, &get);

    let mut occupied: HashSet<String> = labels.iter().cloned().collect();
    let mut seen: HashSet<String> = HashSet::new();
    for label in labels.iter_mut() {
        if !seen.insert(label.clone()) {
            let base = label.clone();
            let mut n = 2usize;
            let candidate = loop {
                let next = if base.is_empty() {
                    format!("#{n}")
                } else {
                    format!("{base} · #{n}")
                };
                if !occupied.contains(&next) {
                    break next;
                }
                n += 1;
            };
            occupied.insert(candidate.clone());
            seen.insert(candidate.clone());
            *label = candidate;
        }
    }
}

fn run_disambiguation<T>(
    items: &[T],
    labels: &mut [String],
    used: &mut [[bool; 4]],
    fold_case: bool,
    get: &impl Fn(&T, usize) -> Option<&str>,
) {
    let key_of = |s: &str| {
        if fold_case {
            s.to_ascii_lowercase()
        } else {
            s.to_owned()
        }
    };

    loop {
        let mut changed = false;
        for step in 0..4 {
            let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
            for (idx, label) in labels.iter().enumerate() {
                groups.entry(key_of(label)).or_default().push(idx);
            }
            let mut any_collision = false;
            for indices in groups.values() {
                if indices.len() <= 1 {
                    continue;
                }
                any_collision = true;
                let candidates: Vec<Option<&str>> = indices
                    .iter()
                    .map(|&idx| {
                        (!used[idx][step])
                            .then(|| get(&items[idx], step))
                            .flatten()
                            .filter(|extra| {
                                !fold_case
                                    || !labels[idx]
                                        .split(" · ")
                                        .any(|part| part.eq_ignore_ascii_case(extra))
                            })
                    })
                    .collect();
                let distinct: HashSet<Option<String>> =
                    candidates.iter().map(|c| c.map(&key_of)).collect();
                if distinct.len() <= 1 {
                    continue;
                }
                for (&idx, candidate) in indices.iter().zip(candidates) {
                    if let Some(extra) = candidate {
                        if !labels[idx].is_empty() {
                            labels[idx].push_str(" · ");
                        }
                        labels[idx].push_str(extra);
                        used[idx][step] = true;
                        changed = true;
                    }
                }
            }
            if !any_collision {
                return;
            }
        }
        if !changed {
            return;
        }
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn active_providers(providers: &[ServerProvider]) -> impl Iterator<Item = &ServerProvider> {
    providers
        .iter()
        .filter(|p| p.enabled && p.installed && p.status != "disabled")
}

fn has_mergeable_limits(limits: &UsageLimits) -> bool {
    limits.unavailable.is_none() && (!limits.windows.is_empty() || limits.reset_credits.is_some())
}

fn base_identity(
    driver: &str,
    email: Option<&str>,
    limits: Option<&UsageLimits>,
) -> Option<BaseIdentity> {
    if let Some(email) = non_empty(email) {
        return Some(BaseIdentity::Email {
            driver: driver.to_owned(),
            email: email.to_ascii_lowercase(),
        });
    }
    if let Some(fp) = non_empty(limits.and_then(|l| l.credential_fingerprint.as_deref())) {
        return Some(BaseIdentity::Credential {
            driver: driver.to_owned(),
            fingerprint: fp.to_owned(),
        });
    }
    None
}

fn build_workspace_index(state: &UsageState) -> HashMap<BaseIdentity, HashSet<String>> {
    let mut index: HashMap<BaseIdentity, HashSet<String>> = HashMap::new();
    for provider in active_providers(&state.providers) {
        let email = provider.auth.as_ref().and_then(|a| a.email.as_deref());
        let ws = non_empty(
            provider
                .auth
                .as_ref()
                .and_then(|a| a.workspace_id.as_deref()),
        );
        if let (Some(base), Some(ws)) = (
            base_identity(&provider.driver, email, provider.usage_limits.as_ref()),
            ws,
        ) {
            index.entry(base).or_default().insert(ws.to_owned());
        }
    }
    for source in &state.sources {
        let UsageLimitSource::CliProxy(source) = source else {
            continue;
        };
        for account in &source.accounts {
            if let (Some(base), Some(ws)) = (
                base_identity(
                    &account.driver,
                    account.email.as_deref(),
                    Some(&account.usage_limits),
                ),
                non_empty(account.workspace_id.as_deref()),
            ) {
                index.entry(base).or_default().insert(ws.to_owned());
            }
        }
    }
    index
}

fn resolve_identity(
    base: Option<BaseIdentity>,
    workspace_id: Option<&str>,
    workspace_index: &HashMap<BaseIdentity, HashSet<String>>,
) -> Option<AccountIdentity> {
    let base = base?;
    if let Some(ws) = non_empty(workspace_id) {
        return Some(AccountIdentity::Scoped {
            base,
            workspace: ws.to_owned(),
        });
    }
    match workspace_index.get(&base) {
        Some(workspaces) if workspaces.len() == 1 => {
            let only = workspaces.iter().next()?.clone();
            Some(AccountIdentity::Scoped {
                base,
                workspace: only,
            })
        }
        Some(_) => None,
        None => Some(AccountIdentity::Unscoped(base)),
    }
}

fn provider_identity(
    provider: &ServerProvider,
    workspace_index: &HashMap<BaseIdentity, HashSet<String>>,
) -> Option<AccountIdentity> {
    let email = provider.auth.as_ref().and_then(|a| a.email.as_deref());
    let ws = provider
        .auth
        .as_ref()
        .and_then(|a| a.workspace_id.as_deref());
    resolve_identity(
        base_identity(&provider.driver, email, provider.usage_limits.as_ref()),
        ws,
        workspace_index,
    )
}

fn account_identity(
    account: &UsageLimitSourceAccount,
    workspace_index: &HashMap<BaseIdentity, HashSet<String>>,
) -> Option<AccountIdentity> {
    resolve_identity(
        base_identity(
            &account.driver,
            account.email.as_deref(),
            Some(&account.usage_limits),
        ),
        account.workspace_id.as_deref(),
        workspace_index,
    )
}

fn provider_key(
    provider: &ServerProvider,
    workspace_index: &HashMap<BaseIdentity, HashSet<String>>,
) -> EntryKey {
    provider_identity(provider, workspace_index).map_or_else(
        || EntryKey::Provider(provider.instance_id.clone()),
        EntryKey::Identity,
    )
}

fn source_account_key(
    source: &CliProxySource,
    account: &UsageLimitSourceAccount,
    workspace_index: &HashMap<BaseIdentity, HashSet<String>>,
) -> EntryKey {
    account_identity(account, workspace_index).map_or_else(
        || {
            let scope = non_empty(source.endpoint.as_deref())
                .map(|ep| SourceScope::Endpoint(ep.to_owned()))
                .unwrap_or_else(|| SourceScope::SourceId(source.id.clone()));
            EntryKey::SourceAccount {
                driver: account.driver.clone(),
                scope,
                account_id: account.id.clone(),
                workspace_id: non_empty(account.workspace_id.as_deref()).map(str::to_owned),
            }
        },
        EntryKey::Identity,
    )
}

fn is_newer(candidate: &str, existing: &str) -> bool {
    match (
        candidate.parse::<Timestamp>(),
        existing.parse::<Timestamp>(),
    ) {
        (Ok(a), Ok(b)) => a > b,
        _ => candidate > existing,
    }
}

fn collect_entries(
    state: &UsageState,
    workspace_index: &HashMap<BaseIdentity, HashSet<String>>,
) -> Vec<UsageEntry> {
    let mut entries: Vec<UsageEntry> = Vec::new();
    let mut key_to_idx: HashMap<EntryKey, usize> = HashMap::new();

    let mut upsert = |candidate: UsageEntry| {
        if let Some(&idx) = key_to_idx.get(&candidate.key) {
            let existing = &mut entries[idx];
            if let Some((cand_count, cand_ts)) = candidate.reset_credits
                && existing
                    .reset_credits
                    .as_ref()
                    .is_none_or(|(_, existing_ts)| is_newer(&cand_ts, existing_ts))
            {
                existing.reset_credits = Some((cand_count, cand_ts));
            }
            if !candidate.windows.is_empty()
                && let Some(cand_ts) = candidate.windows_checked_at
                && existing
                    .windows_checked_at
                    .as_deref()
                    .is_none_or(|existing_ts| is_newer(&cand_ts, existing_ts))
            {
                existing.windows = candidate.windows;
                existing.windows_checked_at = Some(cand_ts);
            }
            if existing.email.is_none() {
                existing.email = candidate.email;
            }
            if existing.workspace_id.is_none() {
                existing.workspace_id = candidate.workspace_id;
            }
            if existing.source_label.is_none() {
                existing.source_label = candidate.source_label;
            }
            if existing.source_id.is_none() {
                existing.source_id = candidate.source_id;
            }
            if existing.display_name.is_none() {
                existing.display_name = candidate.display_name;
            }
        } else {
            key_to_idx.insert(candidate.key.clone(), entries.len());
            entries.push(candidate);
        }
    };

    for provider in active_providers(&state.providers) {
        let Some(limits) = &provider.usage_limits else {
            continue;
        };
        if !has_mergeable_limits(limits) {
            continue;
        }
        upsert(UsageEntry {
            key: provider_key(provider, workspace_index),
            driver: Some(provider.driver.clone()),
            display_name: non_empty(provider.display_name.as_deref()).map(str::to_owned),
            email: non_empty(provider.auth.as_ref().and_then(|a| a.email.as_deref()))
                .map(str::to_owned),
            workspace_id: non_empty(
                provider
                    .auth
                    .as_ref()
                    .and_then(|a| a.workspace_id.as_deref()),
            )
            .map(str::to_owned),
            source_label: None,
            source_id: None,
            fallback_id: provider.instance_id.clone(),
            windows_checked_at: (!limits.windows.is_empty()).then(|| limits.checked_at.clone()),
            windows: limits.windows.clone(),
            reset_credits: limits
                .reset_credits
                .as_ref()
                .map(|c| (c.available_count, limits.checked_at.clone())),
        });
    }

    for source in &state.sources {
        match source {
            UsageLimitSource::Http(source) => {
                for account in &source.quota_accounts {
                    if account.windows.is_empty() {
                        continue;
                    }
                    upsert(UsageEntry {
                        key: EntryKey::Http {
                            source_id: source.id.clone(),
                            account_id: account.id.clone(),
                        },
                        driver: None,
                        display_name: non_empty(Some(&account.label)).map(str::to_owned),
                        email: None,
                        workspace_id: None,
                        source_label: non_empty(Some(&source.label)).map(str::to_owned),
                        source_id: non_empty(Some(&source.id)).map(str::to_owned),
                        fallback_id: account.id.clone(),
                        windows_checked_at: Some(source.checked_at.clone()),
                        windows: account.windows.clone(),
                        reset_credits: None,
                    });
                }
            }
            UsageLimitSource::CliProxy(source) => {
                for account in &source.accounts {
                    if !has_mergeable_limits(&account.usage_limits) {
                        continue;
                    }
                    upsert(UsageEntry {
                        key: source_account_key(source, account, workspace_index),
                        driver: Some(account.driver.clone()),
                        display_name: None,
                        email: non_empty(account.email.as_deref()).map(str::to_owned),
                        workspace_id: non_empty(account.workspace_id.as_deref()).map(str::to_owned),
                        source_label: non_empty(Some(&source.label)).map(str::to_owned),
                        source_id: non_empty(Some(&source.id)).map(str::to_owned),
                        fallback_id: strip_json_suffix(&account.id).to_owned(),
                        windows_checked_at: (!account.usage_limits.windows.is_empty())
                            .then(|| account.usage_limits.checked_at.clone()),
                        windows: account.usage_limits.windows.clone(),
                        reset_credits: account
                            .usage_limits
                            .reset_credits
                            .as_ref()
                            .map(|c| (c.available_count, account.usage_limits.checked_at.clone())),
                    });
                }
            }
            UsageLimitSource::Unsupported => {}
        }
    }

    entries.retain(|entry| {
        !entry.windows.is_empty()
            || entry
                .reset_credits
                .as_ref()
                .is_some_and(|(count, _)| *count > 0)
    });

    entries
}

fn strip_json_suffix(id: &str) -> &str {
    let trimmed = id.trim();
    trimmed
        .strip_suffix(".json")
        .or_else(|| trimmed.strip_suffix(".JSON"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
}

fn driver_label(driver: &str) -> String {
    match driver {
        "claudeAgent" => "claude".to_owned(),
        other => other.to_ascii_lowercase(),
    }
}

fn remaining_percent(used_percent: f64) -> u8 {
    (100.0 - used_percent).round().clamp(0.0, 100.0) as u8
}

fn format_updated(checked_at: Timestamp, now: Timestamp) -> String {
    let delta = now.duration_since(checked_at);
    if !delta.is_positive() {
        return "updated just now".to_owned();
    }
    let total_mins = delta.as_secs() / 60;
    if total_mins == 0 {
        return "updated just now".to_owned();
    }
    let days = total_mins / (24 * 60);
    let hours = (total_mins % (24 * 60)) / 60;
    if days > 0 {
        format!("updated {days}d ago")
    } else if hours > 0 {
        format!("updated {hours}h ago")
    } else {
        format!("updated {total_mins}m ago")
    }
}

fn format_reset(resets_at: &str, now: Timestamp) -> Option<String> {
    let target = resets_at.parse::<Timestamp>().ok()?;
    let delta = target.duration_since(now);
    if !delta.is_positive() {
        return Some("resets now".to_owned());
    }
    let total_mins = delta.as_secs() / 60;
    if total_mins == 0 {
        return Some("resets in <1m".to_owned());
    }
    let days = total_mins / (24 * 60);
    let hours = (total_mins % (24 * 60)) / 60;
    let mins = total_mins % 60;
    if days > 0 {
        Some(format!("resets in {days}d {hours}h"))
    } else if hours > 0 {
        Some(format!("resets in {hours}h {mins}m"))
    } else {
        Some(format!("resets in {mins}m"))
    }
}

#[cfg(test)]
#[path = "../tests/unit/usage.rs"]
mod tests;
