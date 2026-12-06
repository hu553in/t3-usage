use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(tag = "_tag")]
pub(crate) enum RpcMessage {
    Chunk {
        #[serde(rename = "requestId")]
        request_id: String,
        #[serde(default)]
        values: Vec<serde_json::Value>,
    },
    Exit {
        #[serde(rename = "requestId")]
        request_id: String,
        exit: serde_json::Value,
    },
    Pong,
    Defect,
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum ServerConfigStreamEvent {
    #[serde(rename = "snapshot")]
    Snapshot { config: ServerConfigSnapshot },
    #[serde(rename = "providerStatuses")]
    ProviderStatuses { payload: ProvidersPayload },
    #[serde(rename = "providerStatusDeltas")]
    ProviderStatusDeltas { payload: ProvidersPayload },
    #[serde(rename = "usageLimitSourcesUpdated")]
    UsageLimitSourcesUpdated { payload: UsageLimitSourcesPayload },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ServerConfigSnapshot {
    #[serde(default)]
    providers: Vec<ServerProvider>,
    #[serde(default, rename = "usageLimitSources")]
    usage_limit_sources: Option<Vec<UsageLimitSource>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ProvidersPayload {
    #[serde(default)]
    providers: Vec<ServerProvider>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct UsageLimitSourcesPayload {
    #[serde(default)]
    sources: Vec<UsageLimitSource>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ServerProvider {
    #[serde(rename = "instanceId")]
    instance_id: String,
    driver: String,
    #[serde(default, rename = "displayName")]
    display_name: Option<String>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    installed: bool,
    #[serde(default)]
    status: Option<String>,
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
    #[serde(default)]
    windows: Vec<UsageWindow>,
    #[serde(default, rename = "zeroSpendCap")]
    zero_spend_cap: Option<bool>,
    #[serde(default, rename = "credentialFingerprint")]
    credential_fingerprint: Option<String>,
    #[serde(default, rename = "resetCredits")]
    reset_credits: Option<ResetCredits>,
    #[serde(default)]
    unavailable: Option<UsageUnavailable>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct UsageWindow {
    id: String,
    kind: String,
    label: String,
    #[serde(rename = "usedPercent")]
    used_percent: f64,
    #[serde(default, rename = "resetsAt")]
    resets_at: Option<String>,
    #[serde(default, rename = "windowDurationMins")]
    window_duration_mins: Option<u64>,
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

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct UsageLimitSource {
    id: String,
    kind: String,
    label: String,
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default, rename = "checkedAt")]
    checked_at: String,
    #[serde(default)]
    accounts: Vec<UsageLimitSourceAccount>,
    #[serde(default, rename = "quotaAccounts")]
    quota_accounts: Vec<HttpQuotaAccount>,
    #[serde(default)]
    error: Option<String>,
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
    #[serde(default)]
    windows: Vec<UsageWindow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormattedLine {
    pub(crate) text: String,
    pub(crate) bold: bool,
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

    pub(crate) fn formatted_lines(&self, now: Timestamp) -> Vec<FormattedLine> {
        if !self.received_snapshot {
            return vec![FormattedLine {
                text: "Connecting...".to_owned(),
                bold: false,
            }];
        }
        let entries = collect_entries(self);
        if entries.is_empty() {
            return vec![FormattedLine {
                text: "No usage limits reported.".to_owned(),
                bold: false,
            }];
        }

        let mut driver_counts: HashMap<&str, usize> = HashMap::new();
        for entry in &entries {
            if let Some(driver) = entry.driver.as_deref() {
                *driver_counts.entry(driver).or_default() += 1;
            }
        }

        let rendered: Vec<(String, Vec<RenderedRow>)> = entries
            .iter()
            .map(|entry| {
                let title = entry.title(&driver_counts);
                let mut rows = Vec::new();
                if entry.windows.is_empty() && entry.zero_spend_cap {
                    rows.push(RenderedRow {
                        label: "cap".to_owned(),
                        value: "$0 spend cap".to_owned(),
                        reset: None,
                    });
                } else {
                    for window in &entry.windows {
                        rows.push(RenderedRow {
                            label: short_window_label(window),
                            value: format!("{}% left", remaining_percent(window.used_percent)),
                            reset: window
                                .resets_at
                                .as_deref()
                                .and_then(|ts| format_reset(ts, now)),
                        });
                    }
                }
                if let Some(count) = entry.reset_credits
                    && count > 0
                {
                    rows.push(RenderedRow {
                        label: "resets".to_owned(),
                        value: format!("{count} banked"),
                        reset: None,
                    });
                }
                (title, rows)
            })
            .collect();

        let value_width = rendered
            .iter()
            .flat_map(|(_, rows)| {
                rows.iter()
                    .filter(|r| r.reset.is_some())
                    .map(|r| r.value.chars().count())
            })
            .max()
            .unwrap_or(0);

        let mut lines = Vec::new();
        for (idx, (title, rows)) in rendered.into_iter().enumerate() {
            if idx > 0 {
                lines.push(FormattedLine {
                    text: String::new(),
                    bold: false,
                });
            }
            lines.push(FormattedLine {
                text: title,
                bold: true,
            });
            lines.push(FormattedLine {
                text: String::new(),
                bold: false,
            });
            let label_width = rows
                .iter()
                .map(|r| r.label.chars().count())
                .max()
                .unwrap_or(0)
                .max(6);
            for row in rows {
                let mut line = String::new();
                line.push_str(&row.label);
                let label_pad = label_width.saturating_sub(row.label.chars().count()) + 2;
                for _ in 0..label_pad {
                    line.push(' ');
                }
                line.push_str(&row.value);
                if let Some(reset) = &row.reset {
                    let value_pad = value_width.saturating_sub(row.value.chars().count()) + 2;
                    for _ in 0..value_pad {
                        line.push(' ');
                    }
                    line.push_str(reset);
                }
                lines.push(FormattedLine {
                    text: line,
                    bold: false,
                });
            }
        }
        lines
    }

    pub(crate) fn probe_error(&self) -> Option<String> {
        let workspace_index = build_workspace_index(self);
        let mut working_identities = HashSet::new();

        for provider in active_providers(&self.providers) {
            if let Some(limits) = &provider.usage_limits
                && is_available(limits)
                && let Some(id) = provider_identity(provider, &workspace_index)
            {
                working_identities.insert(id);
            }
        }
        for source in &self.sources {
            for account in &source.accounts {
                if is_available(&account.usage_limits)
                    && let Some(id) = account_identity(account, &workspace_index)
                {
                    working_identities.insert(id);
                }
            }
        }

        let mut errors = Vec::new();
        let mut seen = HashSet::new();
        let mut push_unique = |msg: String| {
            if seen.insert(msg.clone()) {
                errors.push(msg);
            }
        };

        for provider in active_providers(&self.providers) {
            if let Some(limits) = &provider.usage_limits
                && let Some(unavail) = &limits.unavailable
                && unavail.reason == "probeFailed"
            {
                let superseded = provider_identity(provider, &workspace_index)
                    .is_some_and(|id| working_identities.contains(&id));
                if !superseded {
                    let name =
                        non_empty(provider.display_name.as_deref()).unwrap_or(&provider.driver);
                    let msg =
                        non_empty(unavail.message.as_deref()).unwrap_or("Could not read limits.");
                    push_unique(format!("{name}: {msg}"));
                }
            }
        }

        for source in &self.sources {
            if let Some(err) = non_empty(source.error.as_deref()) {
                push_unique(format!("{}: {err}", source.label));
            }
            for account in &source.accounts {
                if let Some(unavail) = &account.usage_limits.unavailable
                    && unavail.reason == "probeFailed"
                {
                    let superseded = account_identity(account, &workspace_index)
                        .is_some_and(|id| working_identities.contains(&id));
                    if !superseded {
                        let who = non_empty(account.email.as_deref())
                            .unwrap_or_else(|| strip_json_suffix(&account.id));
                        let msg = non_empty(unavail.message.as_deref())
                            .unwrap_or("Could not read limits.");
                        push_unique(format!("{} · {who}: {msg}", source.label));
                    }
                }
            }
        }

        if errors.is_empty() {
            None
        } else {
            Some(errors.join("\n"))
        }
    }
}

struct RenderedRow {
    label: String,
    value: String,
    reset: Option<String>,
}

struct UsageEntry {
    driver: Option<String>,
    display_name: Option<String>,
    email: Option<String>,
    fallback_id: String,
    checked_at: String,
    windows: Vec<UsageWindow>,
    zero_spend_cap: bool,
    reset_credits: Option<u64>,
}

impl UsageEntry {
    fn title(&self, driver_counts: &HashMap<&str, usize>) -> String {
        let Some(driver) = self.driver.as_deref() else {
            return self
                .display_name
                .clone()
                .unwrap_or_else(|| self.fallback_id.clone());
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
        format!("{base} · {}", self.fallback_id)
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn active_providers(providers: &[ServerProvider]) -> impl Iterator<Item = &ServerProvider> {
    providers
        .iter()
        .filter(|p| p.enabled && p.installed && p.status.as_deref() != Some("disabled"))
}

fn is_available(limits: &UsageLimits) -> bool {
    limits.unavailable.is_none()
        && (!limits.windows.is_empty() || limits.zero_spend_cap == Some(true))
}

fn base_identity(
    driver: &str,
    email: Option<&str>,
    limits: Option<&UsageLimits>,
) -> Option<String> {
    if let Some(email) = non_empty(email) {
        return Some(format!("{driver}:{}", email.to_ascii_lowercase()));
    }
    if let Some(fp) = non_empty(limits.and_then(|l| l.credential_fingerprint.as_deref())) {
        return Some(format!("{driver}:credential:{fp}"));
    }
    None
}

fn build_workspace_index(state: &UsageState) -> HashMap<String, HashSet<String>> {
    let mut index: HashMap<String, HashSet<String>> = HashMap::new();
    for provider in active_providers(&state.providers) {
        let email = provider.auth.as_ref().and_then(|a| a.email.as_deref());
        let ws = provider
            .auth
            .as_ref()
            .and_then(|a| a.workspace_id.as_deref());
        if let (Some(base), Some(ws)) = (
            base_identity(&provider.driver, email, provider.usage_limits.as_ref()),
            ws,
        ) {
            index.entry(base).or_default().insert(ws.to_owned());
        }
    }
    for source in &state.sources {
        for account in &source.accounts {
            if let (Some(base), Some(ws)) = (
                base_identity(
                    &account.driver,
                    account.email.as_deref(),
                    Some(&account.usage_limits),
                ),
                account.workspace_id.as_deref(),
            ) {
                index.entry(base).or_default().insert(ws.to_owned());
            }
        }
    }
    index
}

fn resolve_identity(
    base: Option<String>,
    workspace_id: Option<&str>,
    workspace_index: &HashMap<String, HashSet<String>>,
) -> Option<String> {
    let base = base?;
    if let Some(ws) = workspace_id {
        return Some(format!("{base}:{ws}"));
    }
    match workspace_index.get(&base) {
        Some(workspaces) if workspaces.len() == 1 => {
            let only = workspaces.iter().next()?;
            Some(format!("{base}:{only}"))
        }
        Some(_) => None,
        None => Some(base),
    }
}

fn provider_identity(
    provider: &ServerProvider,
    workspace_index: &HashMap<String, HashSet<String>>,
) -> Option<String> {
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
    workspace_index: &HashMap<String, HashSet<String>>,
) -> Option<String> {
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

fn is_newer(candidate: &str, existing: &str) -> bool {
    match (
        candidate.parse::<Timestamp>(),
        existing.parse::<Timestamp>(),
    ) {
        (Ok(a), Ok(b)) => a > b,
        _ => candidate > existing,
    }
}

fn collect_entries(state: &UsageState) -> Vec<UsageEntry> {
    let workspace_index = build_workspace_index(state);
    let mut entries: Vec<UsageEntry> = Vec::new();
    let mut key_to_idx: HashMap<String, usize> = HashMap::new();

    let mut upsert = |key: String, candidate: UsageEntry| {
        if let Some(&idx) = key_to_idx.get(&key) {
            let existing = &mut entries[idx];
            let newer = is_newer(&candidate.checked_at, &existing.checked_at);
            if candidate.reset_credits.is_some() && (existing.reset_credits.is_none() || newer) {
                existing.reset_credits = candidate.reset_credits;
            }
            if newer {
                existing.checked_at = candidate.checked_at;
                existing.windows = candidate.windows;
                existing.zero_spend_cap = candidate.zero_spend_cap;
            }
            if existing.email.is_none() {
                existing.email = candidate.email;
            }
            if existing.display_name.is_none() {
                existing.display_name = candidate.display_name;
            }
        } else {
            key_to_idx.insert(key, entries.len());
            entries.push(candidate);
        }
    };

    for provider in active_providers(&state.providers) {
        let Some(limits) = &provider.usage_limits else {
            continue;
        };
        if !is_available(limits) {
            continue;
        }
        let key = provider_identity(provider, &workspace_index)
            .unwrap_or_else(|| format!("provider:{}", provider.instance_id));
        upsert(
            key,
            UsageEntry {
                driver: Some(provider.driver.clone()),
                display_name: non_empty(provider.display_name.as_deref()).map(str::to_owned),
                email: non_empty(provider.auth.as_ref().and_then(|a| a.email.as_deref()))
                    .map(str::to_owned),
                fallback_id: provider.instance_id.clone(),
                checked_at: limits.checked_at.clone(),
                windows: limits.windows.clone(),
                zero_spend_cap: limits.zero_spend_cap == Some(true),
                reset_credits: limits.reset_credits.as_ref().map(|c| c.available_count),
            },
        );
    }

    for source in &state.sources {
        if source.kind == "http" {
            for account in &source.quota_accounts {
                if account.windows.is_empty() {
                    continue;
                }
                let key = format!("http:{}:{}", source.id, account.id);
                upsert(
                    key,
                    UsageEntry {
                        driver: None,
                        display_name: non_empty(Some(&account.label)).map(str::to_owned),
                        email: None,
                        fallback_id: account.id.clone(),
                        checked_at: source.checked_at.clone(),
                        windows: account.windows.clone(),
                        zero_spend_cap: false,
                        reset_credits: None,
                    },
                );
            }
            continue;
        }

        for account in &source.accounts {
            if !is_available(&account.usage_limits) {
                continue;
            }
            let key = account_identity(account, &workspace_index).unwrap_or_else(|| {
                let scope = source.endpoint.as_deref().unwrap_or(&source.id);
                match &account.workspace_id {
                    Some(ws) => format!("source:{scope}:{}:{ws}", account.id),
                    None => format!("source:{scope}:{}", account.id),
                }
            });
            upsert(
                key,
                UsageEntry {
                    driver: Some(account.driver.clone()),
                    display_name: None,
                    email: non_empty(account.email.as_deref()).map(str::to_owned),
                    fallback_id: strip_json_suffix(&account.id).to_owned(),
                    checked_at: account.usage_limits.checked_at.clone(),
                    windows: account.usage_limits.windows.clone(),
                    zero_spend_cap: account.usage_limits.zero_spend_cap == Some(true),
                    reset_credits: account
                        .usage_limits
                        .reset_credits
                        .as_ref()
                        .map(|c| c.available_count),
                },
            );
        }
    }

    entries
}

fn strip_json_suffix(id: &str) -> &str {
    id.strip_suffix(".json")
        .or_else(|| id.strip_suffix(".JSON"))
        .unwrap_or(id)
}

fn driver_label(driver: &str) -> String {
    match driver {
        "claudeAgent" => "claude".to_owned(),
        other => other.to_ascii_lowercase(),
    }
}

fn short_window_label(window: &UsageWindow) -> String {
    if window.id == "five_hour" || window.window_duration_mins == Some(300) {
        return "5h".to_owned();
    }
    if window.kind == "session"
        && let Some(mins) = window.window_duration_mins
        && mins >= 60
        && mins.is_multiple_of(60)
    {
        return format!("{}h", mins / 60);
    }
    if window.kind == "weekly"
        && (window.id == "seven_day" || window.label.eq_ignore_ascii_case("weekly"))
    {
        return "weekly".to_owned();
    }
    if window.kind == "monthly" && window.label.eq_ignore_ascii_case("monthly") {
        return "monthly".to_owned();
    }
    window.label.trim().to_ascii_lowercase()
}

fn remaining_percent(used_percent: f64) -> u8 {
    if !used_percent.is_finite() {
        return 0;
    }
    (100.0 - used_percent).round().clamp(0.0, 100.0) as u8
}

fn format_reset(resets_at: &str, now: Timestamp) -> Option<String> {
    let target = resets_at.parse::<Timestamp>().ok()?;
    let delta = target.as_second() - now.as_second();
    if delta <= 0 {
        return Some("resets now".to_owned());
    }
    let total_mins = delta / 60;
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
