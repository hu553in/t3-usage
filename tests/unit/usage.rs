use jiff::Timestamp;

use super::{ServerConfigStreamEvent, UsageState, format_reset, remaining_percent};

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn render_text(state: &UsageState, now: Timestamp) -> String {
    state
        .formatted_lines(now)
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn formats_providers_and_cliproxy_sources_with_aligned_columns() {
    let mut state = UsageState::default();
    let now = ts("2026-12-06T17:20:00Z");

    assert_eq!(render_text(&state, now), "Connecting...");

    let snapshot: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "snapshot",
          "config": {
            "providers": [
              {
                "instanceId": "codex",
                "driver": "codex",
                "displayName": "Codex",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:20:00Z",
                  "windows": [
                    {
                      "id": "primary",
                      "kind": "weekly",
                      "label": "Weekly",
                      "usedPercent": 100,
                      "resetsAt": "2026-12-10T07:55:00Z",
                      "windowDurationMins": 10080
                    }
                  ],
                  "resetCredits": { "availableCount": 2 }
                }
              },
              {
                "instanceId": "claudeAgent",
                "driver": "claudeAgent",
                "displayName": "Claude Work",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:07:00Z",
                  "windows": [],
                  "unavailable": { "reason": "unsupported" }
                }
              },
              {
                "instanceId": "opencode",
                "driver": "opencode",
                "displayName": "OpenCode",
                "enabled": false,
                "installed": false,
                "status": "disabled",
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:08:00Z",
                  "windows": [],
                  "unavailable": { "reason": "unsupported" }
                }
              }
            ]
          }
        }"#,
    )
    .unwrap();
    assert!(state.apply_event(snapshot));

    let sources: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "usageLimitSourcesUpdated",
          "payload": {
            "sources": [
              {
                "id": "cliproxy-hub",
                "kind": "cliproxy",
                "label": "hub.example",
                "checkedAt": "2026-12-06T17:08:20Z",
                "accounts": [
                  {
                    "id": "claude-acct.json",
                    "driver": "claudeAgent",
                    "email": "user@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:08:21Z",
                      "windows": [
                        {
                          "id": "five_hour",
                          "kind": "session",
                          "label": "Session",
                          "usedPercent": 42,
                          "resetsAt": "2026-12-06T17:38:00Z",
                          "windowDurationMins": 300
                        },
                        {
                          "id": "seven_day",
                          "kind": "weekly",
                          "label": "Weekly",
                          "usedPercent": 38,
                          "resetsAt": "2026-12-08T16:59:00Z",
                          "windowDurationMins": 10080
                        }
                      ]
                    }
                  }
                ]
              }
            ]
          }
        }"#,
    )
    .unwrap();
    assert!(state.apply_event(sources));
    assert_eq!(state.probe_error(), None);

    let expected = [
        "codex",
        "",
        "weekly  0% left   resets in 3d 14h",
        "resets  2 banked",
        "",
        "claude",
        "",
        "5h      58% left  resets in 18m",
        "weekly  62% left  resets in 1d 23h",
    ]
    .join("\n");
    assert_eq!(render_text(&state, now), expected);

    let lines = state.formatted_lines(now);
    assert!(lines[0].bold && lines[0].text == "codex");
    assert!(!lines[1].bold && lines[1].text.is_empty());
    assert!(!lines[2].bold);
    assert!(lines[5].bold && lines[5].text == "claude");
    assert!(!lines[6].bold && lines[6].text.is_empty());
}

#[test]
fn long_label_or_spend_cap_in_one_provider_does_not_bloat_other_providers() {
    let mut state = UsageState::default();
    let now = ts("2026-12-06T17:20:00Z");

    let snapshot: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "snapshot",
          "config": {
            "providers": [
              {
                "instanceId": "codex",
                "driver": "codex",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:20:00Z",
                  "windows": [
                    {
                      "id": "five_hour",
                      "kind": "session",
                      "label": "Session",
                      "usedPercent": 100,
                      "resetsAt": "2026-12-06T17:19:00Z",
                      "windowDurationMins": 300
                    }
                  ]
                }
              },
              {
                "instanceId": "cursor",
                "driver": "cursor",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:20:00Z",
                  "windows": [
                    { "id": "autoPercentUsed", "kind": "monthly", "label": "Cursor Models", "usedPercent": 44 }
                  ]
                }
              },
              {
                "instanceId": "opencode",
                "driver": "opencode",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:20:00Z",
                  "windows": [],
                  "zeroSpendCap": true
                }
              }
            ]
          }
        }"#,
    )
    .unwrap();
    state.apply_event(snapshot);

    let expected = [
        "codex",
        "",
        "5h      0% left  resets now",
        "",
        "cursor",
        "",
        "cursor models  56% left",
        "",
        "opencode",
        "",
        "cap     $0 spend cap",
    ]
    .join("\n");
    assert_eq!(render_text(&state, now), expected);
}

#[test]
fn deduplicates_same_account_between_provider_and_cliproxy_keeping_newer() {
    let mut state = UsageState::default();
    let now = ts("2026-12-06T18:00:00Z");

    let snapshot: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "snapshot",
          "config": {
            "providers": [
              {
                "instanceId": "claude-local",
                "driver": "claudeAgent",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "auth": { "email": "User@Example.com" },
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:00:00Z",
                  "windows": [
                    { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 20 }
                  ]
                }
              }
            ]
          }
        }"#,
    )
    .unwrap();
    state.apply_event(snapshot);

    let sources: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "usageLimitSourcesUpdated",
          "payload": {
            "sources": [
              {
                "id": "hub",
                "kind": "cliproxy",
                "label": "hub",
                "checkedAt": "2026-12-06T17:55:00Z",
                "accounts": [
                  {
                    "id": "acct.json",
                    "driver": "claudeAgent",
                    "email": "user@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [
                        { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 75 }
                      ]
                    }
                  }
                ]
              }
            ]
          }
        }"#,
    )
    .unwrap();
    state.apply_event(sources);

    assert_eq!(render_text(&state, now), "claude\n\nweekly  25% left");
}

#[test]
fn disambiguates_multiple_accounts_and_filters_superseded_probe_errors() {
    let mut state = UsageState::default();
    let now = ts("2026-12-06T18:00:00Z");

    let snapshot: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "snapshot",
          "config": {
            "providers": [
              {
                "instanceId": "claude-failing-local",
                "driver": "claudeAgent",
                "displayName": "Claude Local",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "auth": { "email": "a@example.com" },
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:50:00Z",
                  "windows": [],
                  "unavailable": { "reason": "probeFailed", "message": "stale local error" }
                }
              }
            ]
          }
        }"#,
    )
    .unwrap();
    state.apply_event(snapshot);

    let sources: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "usageLimitSourcesUpdated",
          "payload": {
            "sources": [
              {
                "id": "hub-1",
                "kind": "cliproxy",
                "label": "hub-1",
                "checkedAt": "2026-12-06T17:55:00Z",
                "accounts": [
                  {
                    "id": "a.json",
                    "driver": "claudeAgent",
                    "email": "a@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [{ "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 10 }]
                    }
                  },
                  {
                    "id": "b.json",
                    "driver": "claudeAgent",
                    "email": "b@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [{ "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 90 }]
                    }
                  },
                  {
                    "id": "broken.json",
                    "driver": "codex",
                    "email": "broken@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [],
                      "unavailable": { "reason": "probeFailed", "message": "HTTP 502" }
                    }
                  }
                ]
              },
              {
                "id": "hub-2",
                "kind": "cliproxy",
                "label": "hub-2",
                "checkedAt": "2026-12-06T17:55:00Z",
                "accounts": [],
                "error": "Connection refused"
              }
            ]
          }
        }"#,
    )
    .unwrap();
    state.apply_event(sources);

    let text = render_text(&state, now);
    assert!(text.contains("claude · a@example.com\n\nweekly  90% left"));
    assert!(text.contains("claude · b@example.com\n\nweekly  10% left"));

    let err = state.probe_error().expect("expected probe error");
    assert!(err.contains("hub-2: Connection refused"));
    assert!(err.contains("hub-1 · broken@example.com: HTTP 502"));
    assert!(!err.contains("stale local error"));
}

#[test]
fn clamps_invalid_percentages_and_formats_sub_minute_and_hour_resets() {
    assert_eq!(remaining_percent(-5.0), 100);
    assert_eq!(remaining_percent(150.0), 0);
    assert_eq!(remaining_percent(f64::NAN), 0);

    let now = ts("2026-12-06T12:00:00Z");
    assert_eq!(
        format_reset("2026-12-06T12:00:30Z", now).as_deref(),
        Some("resets in <1m")
    );
    assert_eq!(
        format_reset("2026-12-06T14:05:00Z", now).as_deref(),
        Some("resets in 2h 5m")
    );
    assert_eq!(format_reset("not-a-timestamp", now), None);
}
