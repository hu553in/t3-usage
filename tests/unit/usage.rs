use jiff::Timestamp;

use super::{
    RpcMessage, ServerConfigStreamEvent, UsageRow, UsageSection, UsageState, UsageView,
    format_reset, format_updated, remaining_percent,
};

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

#[test]
fn validates_v1_wire_decoding_and_rpc_exits() {
    for invalid_event in [
        // Unsupported or missing protocol version (custom ensure_v1).
        r#"{"type":"snapshot","config":{"providers":[]}}"#,
        r#"{"version":2,"type":"snapshot","config":{"providers":[]}}"#,
        r#"{"version":2,"type":"providerStatusDeltas","payload":{"providers":[]}}"#,
        r#"{"version":2,"type":"usageLimitSourcesUpdated","payload":{"sources":[]}}"#,
        // Custom UsageLimitSource rule: healthy http source requires quotaAccounts.
        r#"{"version":1,"type":"usageLimitSourcesUpdated","payload":{"sources":[{"id":"team","kind":"http","label":"Team","checkedAt":"2026-12-06T17:00:00Z"}]}}"#,
        r#"{"version":1,"type":"usageLimitSourcesUpdated","payload":{"sources":[{"id":"team","kind":"http","label":"Team","checkedAt":"2026-12-06T17:00:00Z","quotaAccounts":null}]}}"#,
    ] {
        assert!(
            serde_json::from_str::<ServerConfigStreamEvent>(invalid_event).is_err(),
            "expected invalid event: {invalid_event}"
        );
    }

    // Effect v4 `Schema.toCodecJson` encodes `optional(...)` fields with `undefined` values as `null`.
    for valid_nullable_event in [
        r#"{"version":1,"type":"snapshot","config":{"providers":[],"usageLimitSources":null}}"#,
        r#"{"version":1,"type":"snapshot","config":{"providers":[{"instanceId":"antigravity","driver":"antigravity","enabled":true,"installed":false,"status":"warning","auth":null,"usageLimits":null}]}}"#,
        r#"{"version":1,"type":"snapshot","config":{"providers":[{"instanceId":"codex","driver":"codex","enabled":true,"installed":true,"status":"ready","usageLimits":{"checkedAt":"2026-12-06T17:00:00Z","windows":[],"resetCredits":null,"unavailable":null}}]}}"#,
        r#"{"version":1,"type":"usageLimitSourcesUpdated","payload":{"sources":[{"id":"team","kind":"http","label":"Team","checkedAt":"2026-12-06T17:00:00Z","quotaAccounts":null,"error":"HTTP 502"}]}}"#,
    ] {
        assert!(
            serde_json::from_str::<ServerConfigStreamEvent>(valid_nullable_event).is_ok(),
            "expected valid Effect nullable optional event: {valid_nullable_event}"
        );
    }

    // Outer RpcMessage validation + per-element Chunk isolation via RawValue.
    assert!(serde_json::from_str::<RpcMessage>(r#"{"_tag":"Chunk","requestId":"1"}"#).is_err());
    assert!(
        serde_json::from_str::<RpcMessage>(
            r#"{"_tag":"Chunk","requestId":"2","requestId":"1","values":[]}"#,
        )
        .is_err()
    );
    let Ok(RpcMessage::Chunk { request_id, values }) = serde_json::from_str::<RpcMessage>(
        r#"{"_tag":"Chunk","requestId":"1","values":[{"version":1,"type":"snapshot","config":{"providers":[]},"config":{"providers":[]}},{"version":1,"type":"snapshot","config":{"providers":[]}}]}"#,
    ) else {
        panic!("expected valid outer Chunk envelope");
    };
    assert_eq!(request_id, "1");
    assert!(serde_json::from_str::<ServerConfigStreamEvent>(values[0].get()).is_err());
    assert!(serde_json::from_str::<ServerConfigStreamEvent>(values[1].get()).is_ok());

    // RpcExit: malformed forms decode to exit: None.
    for invalid_exit in [
        r#"{"_tag":"Exit","requestId":"2","exit":[]}"#,
        r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Success"}}"#,
        r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Failure"}}"#,
        r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Failure","cause":[{"_tag":"Interrupt"}]}}"#,
        r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Failure","cause":[{"_tag":"Interrupt","fiberId":"1"}]}}"#,
    ] {
        let Ok(RpcMessage::Exit { exit, .. }) = serde_json::from_str::<RpcMessage>(invalid_exit)
        else {
            panic!("expected Exit envelope for {invalid_exit}");
        };
        assert!(exit.is_none(), "expected invalid exit for {invalid_exit}");
    }

    // Void stream success (`value: null`) vs refresh success (`value: { providers: [...] }`) vs failures.
    let Ok(RpcMessage::Exit {
        exit: Some(void_ok),
        ..
    }) = serde_json::from_str::<RpcMessage>(
        r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Success","value":null}}"#,
    )
    else {
        panic!("expected void Success exit");
    };
    assert!(void_ok.is_valid_stream_exit());
    assert!(!void_ok.is_valid_refresh_exit());

    let Ok(RpcMessage::Exit {
        exit: Some(bad_refresh_ok),
        ..
    }) = serde_json::from_str::<RpcMessage>(
        r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Success","value":{}}}"#,
    )
    else {
        panic!("expected Success exit");
    };
    assert!(!bad_refresh_ok.is_valid_refresh_exit());
    assert!(!bad_refresh_ok.is_valid_stream_exit());

    let Ok(RpcMessage::Exit {
        exit: Some(refresh_ok),
        ..
    }) = serde_json::from_str::<RpcMessage>(
        r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Success","value":{"providers":[]}}}"#,
    )
    else {
        panic!("expected refresh Success exit");
    };
    assert!(refresh_ok.is_valid_refresh_exit());

    for valid_failure in [
        r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Failure","cause":[]}}"#,
        r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Failure","cause":[{"_tag":"Interrupt","fiberId":null}]}}"#,
        r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Failure","cause":[{"_tag":"Fail","error":{"message":"boom"}},{"_tag":"Interrupt","fiberId":7}]}}"#,
    ] {
        let Ok(RpcMessage::Exit {
            exit: Some(exit), ..
        }) = serde_json::from_str::<RpcMessage>(valid_failure)
        else {
            panic!("expected Failure exit for {valid_failure}");
        };
        assert!(exit.is_valid_refresh_exit());
        assert!(exit.is_valid_stream_exit());
    }
}

#[test]
fn formats_providers_and_cliproxy_sources_into_sections() {
    let mut state = UsageState::default();
    let now = ts("2026-12-06T17:20:00Z");

    assert_eq!(
        state.view(now),
        UsageView::Empty("No usage data received yet.")
    );

    let empty_snapshot: ServerConfigStreamEvent =
        serde_json::from_str(r#"{"version":1,"type":"snapshot","config":{"providers":[]}}"#)
            .unwrap();
    assert!(state.apply_event(empty_snapshot));
    assert_eq!(
        state.view(now),
        UsageView::Empty("No usage limits reported.")
    );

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

    assert_eq!(
        state.view(now),
        UsageView::Sections(vec![
            UsageSection {
                title: "codex".to_owned(),
                updated: Some("updated just now".to_owned()),
                rows: vec![
                    UsageRow {
                        label: "weekly".to_owned(),
                        value: "0% left".to_owned(),
                        reset: Some("resets in 3d 14h".to_owned()),
                    },
                    UsageRow {
                        label: "resets".to_owned(),
                        value: "2".to_owned(),
                        reset: None,
                    },
                ],
            },
            UsageSection {
                title: "claude".to_owned(),
                updated: Some("updated 11m ago".to_owned()),
                rows: vec![
                    UsageRow {
                        label: "session".to_owned(),
                        value: "58% left".to_owned(),
                        reset: Some("resets in 18m".to_owned()),
                    },
                    UsageRow {
                        label: "weekly".to_owned(),
                        value: "62% left".to_owned(),
                        reset: Some("resets in 1d 23h".to_owned()),
                    },
                ],
            },
        ])
    );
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
                    { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 80 }
                  ],
                  "resetCredits": { "availableCount": 1 }
                }
              },
              {
                "instanceId": "codex-spent",
                "driver": "codex",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "auth": { "email": "spent@example.com" },
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:00:00Z",
                  "windows": [],
                  "resetCredits": { "availableCount": 3 }
                }
              },
              {
                "instanceId": "codex-credits-only",
                "driver": "codex",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "auth": { "email": "keep@example.com" },
                "usageLimits": {
                  "checkedAt": "2026-12-06T18:00:00Z",
                  "windows": [],
                  "resetCredits": { "availableCount": 3 }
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
                "id": "hub-new",
                "kind": "cliproxy",
                "label": "hub-new",
                "checkedAt": "2026-12-06T18:00:00Z",
                "accounts": [
                  {
                    "id": "acct-new.json",
                    "driver": "claudeAgent",
                    "email": "user@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T18:00:00Z",
                      "windows": [],
                      "resetCredits": { "availableCount": 4 }
                    }
                  },
                  {
                    "id": "spent-zero.json",
                    "driver": "codex",
                    "email": "spent@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T18:00:00Z",
                      "windows": [],
                      "resetCredits": { "availableCount": 0 }
                    }
                  }
                ]
              },
              {
                "id": "hub-mid",
                "kind": "cliproxy",
                "label": "hub-mid",
                "checkedAt": "2026-12-06T17:30:00Z",
                "accounts": [
                  {
                    "id": "acct-mid.json",
                    "driver": "claudeAgent",
                    "email": "user@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:30:00Z",
                      "windows": [
                        { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 20 }
                      ],
                      "resetCredits": { "availableCount": 2 }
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

    assert_eq!(
        state.view(now),
        UsageView::Sections(vec![
            UsageSection {
                title: "claude".to_owned(),
                updated: Some("updated 30m ago".to_owned()),
                rows: vec![
                    UsageRow {
                        label: "weekly".to_owned(),
                        value: "80% left".to_owned(),
                        reset: None,
                    },
                    UsageRow {
                        label: "resets".to_owned(),
                        value: "4".to_owned(),
                        reset: None,
                    },
                ],
            },
            UsageSection {
                title: "codex".to_owned(),
                updated: Some("updated just now".to_owned()),
                rows: vec![UsageRow {
                    label: "resets".to_owned(),
                    value: "3".to_owned(),
                    reset: None,
                }],
            },
        ])
    );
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
              },
              {
                "instanceId": "codex-fail-a",
                "driver": "codex",
                "displayName": "Codex Local",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "auth": { "email": "fail@example.com" },
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:50:00Z",
                  "windows": [],
                  "unavailable": { "reason": "probeFailed", "message": "HTTP 502" }
                }
              },
              {
                "instanceId": "codex-fail-b",
                "driver": "codex",
                "displayName": "Codex Local",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "auth": { "email": "fail@example.com" },
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:50:00Z",
                  "windows": [],
                  "unavailable": { "reason": "probeFailed", "message": "HTTP 502" }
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
                "endpoint": "http://hub-1.local",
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
                    "id": "b-ws1.json",
                    "driver": "claudeAgent",
                    "email": "B@Example.com",
                    "workspaceId": "ws-1",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [{ "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 90 }]
                    }
                  },
                  {
                    "id": "b-ws2.json",
                    "driver": "claudeAgent",
                    "email": "b@example.com",
                    "workspaceId": "ws-2",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [{ "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 60 }]
                    }
                  },
                  {
                    "id": "shared.json",
                    "driver": "claudeAgent",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [{ "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 30 }]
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
                  },
                  {
                    "id": "broken-claude.json",
                    "driver": "claudeAgent",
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
                "id": "hub-1-mirror",
                "kind": "cliproxy",
                "label": "hub-1-mirror",
                "endpoint": "http://hub-1.local",
                "checkedAt": "2026-12-06T17:55:00Z",
                "accounts": [
                  {
                    "id": "shared.json",
                    "driver": "claudeAgent",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [],
                      "unavailable": { "reason": "probeFailed", "message": "stale mirror error" }
                    }
                  },
                  {
                    "id": "shared.json",
                    "driver": "codex",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [],
                      "unavailable": { "reason": "probeFailed", "message": "codex mirror error" }
                    }
                  }
                ]
              },
              {
                "id": "http://hub-1.local",
                "kind": "cliproxy",
                "label": "id-only",
                "checkedAt": "2026-12-06T17:55:00Z",
                "accounts": [
                  {
                    "id": "shared.json",
                    "driver": "claudeAgent",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [],
                      "unavailable": { "reason": "probeFailed", "message": "unrelated id error" }
                    }
                  }
                ]
              },
              {
                "id": "dup-a",
                "kind": "cliproxy",
                "label": "Hub",
                "endpoint": "http://dup-a.local",
                "checkedAt": "2026-12-06T17:55:00Z",
                "accounts": [
                  {
                    "id": "work.json",
                    "driver": "codex",
                    "email": "dup@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [],
                      "unavailable": { "reason": "probeFailed", "message": "HTTP 502" }
                    }
                  }
                ]
              },
              {
                "id": "dup-b",
                "kind": "cliproxy",
                "label": "Hub",
                "endpoint": "http://dup-b.local",
                "checkedAt": "2026-12-06T17:55:00Z",
                "accounts": [
                  {
                    "id": "work.json",
                    "driver": "codex",
                    "email": "dup@example.com",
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
                "accounts": [
                  {
                    "id": "shared.json",
                    "driver": "claudeAgent",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:55:00Z",
                      "windows": [{ "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 45 }]
                    }
                  }
                ],
                "error": "Connection refused"
              },
              {
                "id": "team",
                "kind": "http",
                "label": "Host",
                "checkedAt": "2026-12-06T17:55:00Z",
                "quotaAccounts": [
                  {
                    "id": "a1",
                    "label": "Work",
                    "windows": [{ "label": "Monthly", "usedPercent": 25 }]
                  },
                  {
                    "id": "east:main",
                    "label": "Work",
                    "windows": [{ "label": "Monthly", "usedPercent": 50 }]
                  }
                ]
              },
              {
                "id": "team:east",
                "kind": "http",
                "label": "Host",
                "checkedAt": "2026-12-06T17:55:00Z",
                "quotaAccounts": [
                  {
                    "id": "main",
                    "label": "Work",
                    "windows": [{ "label": "Monthly", "usedPercent": 65 }]
                  }
                ]
              },
              {
                "id": "http-b",
                "kind": "http",
                "label": "Team B",
                "checkedAt": "2026-12-06T17:55:00Z",
                "quotaAccounts": [
                  {
                    "id": "b1",
                    "label": "Work",
                    "windows": [{ "label": "Monthly", "usedPercent": 75 }]
                  }
                ]
              },
              {
                "id": "http-edge",
                "kind": "http",
                "label": "Edge",
                "checkedAt": "2026-12-06T17:55:00Z",
                "quotaAccounts": [
                  {
                    "id": "prod",
                    "label": "Team",
                    "windows": [{ "label": "Monthly", "usedPercent": 15 }]
                  },
                  {
                    "id": "Prod",
                    "label": "Team",
                    "windows": [{ "label": "Monthly", "usedPercent": 20 }]
                  },
                  {
                    "id": "archive",
                    "label": "Team · prod",
                    "windows": [{ "label": "Monthly", "usedPercent": 30 }]
                  },
                  {
                    "id": "a · b",
                    "label": "Sep",
                    "windows": [{ "label": "Monthly", "usedPercent": 40 }]
                  },
                  {
                    "id": "c",
                    "label": "Sep",
                    "windows": [{ "label": "Monthly", "usedPercent": 45 }]
                  },
                  {
                    "id": "b",
                    "label": "Sep · a",
                    "windows": [{ "label": "Monthly", "usedPercent": 55 }]
                  },
                  {
                    "id": "d",
                    "label": "Sep · a",
                    "windows": [{ "label": "Monthly", "usedPercent": 60 }]
                  }
                ]
              }
            ]
          }
        }"#,
    )
    .unwrap();
    state.apply_event(sources);

    assert_eq!(
        state.view(now),
        UsageView::Sections(vec![
            UsageSection {
                title: "claude · a@example.com".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "weekly".to_owned(),
                    value: "90% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "claude · B@Example.com · ws-1".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "weekly".to_owned(),
                    value: "10% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "claude · b@example.com · ws-2".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "weekly".to_owned(),
                    value: "40% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "claude · shared · hub-1".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "weekly".to_owned(),
                    value: "70% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "claude · shared · hub-2".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "weekly".to_owned(),
                    value: "55% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Work · Host · team · a1".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "75% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Work · Host · team · east:main".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "50% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Work · Host · team:east".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "35% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Work · Team B".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "25% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Team · prod".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "85% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Team · Prod".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "80% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Team · prod · archive".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "70% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Sep · a · b".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "60% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Sep · c".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "55% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Sep · a · b · #2".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "45% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Sep · a · d".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "40% left".to_owned(),
                    reset: None,
                }],
            },
        ])
    );

    let err = state.probe_error().expect("expected probe error");
    assert!(err.contains("Codex Local · codex-fail-a: HTTP 502"));
    assert!(err.contains("Codex Local · codex-fail-b: HTTP 502"));
    assert!(err.contains("hub-2: Connection refused"));
    assert!(err.contains("hub-1 · codex · broken@example.com: HTTP 502"));
    assert!(err.contains("hub-1 · claude · broken@example.com: HTTP 502"));
    assert!(err.contains("hub-1-mirror · codex · shared: codex mirror error"));
    assert!(err.contains("id-only · claude · shared: unrelated id error"));
    assert!(err.contains("Hub · codex · dup@example.com · dup-a: HTTP 502"));
    assert!(err.contains("Hub · codex · dup@example.com · dup-b: HTTP 502"));
    assert!(!err.contains("stale local error"));
    assert!(!err.contains("stale mirror error"));
}

#[test]
fn clamps_invalid_percentages_and_formats_reset_boundaries() {
    assert_eq!(remaining_percent(-5.0), 100);
    assert_eq!(remaining_percent(150.0), 0);

    let now = ts("2026-12-06T12:00:00.900Z");
    assert_eq!(
        format_reset("2026-12-06T12:00:00.900Z", now).as_deref(),
        Some("resets now")
    );
    assert_eq!(
        format_reset("2026-12-06T12:00:00.950Z", now).as_deref(),
        Some("resets in <1m")
    );
    assert_eq!(
        format_reset("2026-12-06T12:01:00.100Z", now).as_deref(),
        Some("resets in <1m")
    );
    assert_eq!(
        format_reset("2026-12-06T14:05:00.900Z", now).as_deref(),
        Some("resets in 2h 5m")
    );
    assert_eq!(format_reset("not-a-timestamp", now), None);

    assert_eq!(
        format_updated(ts("2026-12-06T12:00:05.000Z"), now),
        "updated just now"
    );
    assert_eq!(
        format_updated(ts("2026-12-06T11:59:01.000Z"), now),
        "updated just now"
    );
    assert_eq!(
        format_updated(ts("2026-12-06T11:59:00.900Z"), now),
        "updated 1m ago"
    );
    assert_eq!(
        format_updated(ts("2026-12-06T09:55:00.900Z"), now),
        "updated 2h ago"
    );
    assert_eq!(
        format_updated(ts("2026-12-05T10:00:00.900Z"), now),
        "updated 1d ago"
    );
}

#[test]
fn checked_at_ignores_hidden_zero_credits_and_missing_http_timestamp() {
    let mut state = UsageState::default();
    let now = ts("2026-12-06T18:00:00Z");

    let snapshot: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "snapshot",
          "config": {
            "providers": [
              {
                "instanceId": "codex-local",
                "driver": "codex",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "auth": { "email": "user@example.com" },
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:30:00Z",
                  "windows": [
                    { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 40 }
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
                "id": "hub-zero",
                "kind": "cliproxy",
                "label": "hub-zero",
                "checkedAt": "2026-12-06T17:58:00Z",
                "accounts": [
                  {
                    "id": "codex.json",
                    "driver": "codex",
                    "email": "user@example.com",
                    "usageLimits": {
                      "checkedAt": "2026-12-06T17:58:00Z",
                      "windows": [],
                      "resetCredits": { "availableCount": 0 }
                    }
                  }
                ]
              },
              {
                "id": "http-no-ts",
                "kind": "http",
                "label": "No Timestamp",
                "quotaAccounts": [
                  {
                    "id": "a1",
                    "label": "Custom",
                    "windows": [{ "label": "Monthly", "usedPercent": 25 }]
                  }
                ]
              }
            ]
          }
        }"#,
    )
    .unwrap();
    state.apply_event(sources);

    assert_eq!(
        state.view(now),
        UsageView::Sections(vec![
            UsageSection {
                title: "codex".to_owned(),
                updated: Some("updated 30m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "weekly".to_owned(),
                    value: "60% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Custom".to_owned(),
                updated: None,
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "75% left".to_owned(),
                    reset: None,
                }],
            },
        ])
    );
}

#[test]
fn failed_http_source_and_unknown_source_kind_preserve_healthy_siblings() {
    let mut state = UsageState::default();
    let now = ts("2026-12-06T18:00:00Z");

    let mixed_snapshot: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "snapshot",
          "config": {
            "providers": [
              {
                "instanceId": "codex-local",
                "driver": "codex",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-06T17:55:00Z",
                  "windows": [
                    { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 40 }
                  ]
                }
              }
            ],
            "usageLimitSources": [
              {
                "id": "future-src",
                "kind": "futureProvider",
                "label": "Future",
                "accounts": [{ "id": "a1" }]
              }
            ]
          }
        }"#,
    )
    .unwrap();
    assert!(state.apply_event(mixed_snapshot));
    assert_eq!(state.probe_error(), None);
    assert_eq!(
        state.view(now),
        UsageView::Sections(vec![UsageSection {
            title: "codex".to_owned(),
            updated: Some("updated 5m ago".to_owned()),
            rows: vec![UsageRow {
                label: "weekly".to_owned(),
                value: "60% left".to_owned(),
                reset: None,
            }],
        }])
    );

    let sources_update: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "usageLimitSourcesUpdated",
          "payload": {
            "sources": [
              {
                "id": "http-broken",
                "kind": "http",
                "label": "Broken HTTP",
                "checkedAt": "2026-12-06T17:58:00Z",
                "accounts": [],
                "error": "HTTP 502"
              },
              {
                "id": "http-healthy",
                "kind": "http",
                "label": "Healthy HTTP",
                "checkedAt": "2026-12-06T17:58:00Z",
                "quotaAccounts": [
                  {
                    "id": "a1",
                    "label": "Work",
                    "windows": [{ "label": "Monthly", "usedPercent": 25 }]
                  }
                ]
              }
            ]
          }
        }"#,
    )
    .unwrap();
    assert!(state.apply_event(sources_update));
    assert_eq!(
        state.probe_error().as_deref(),
        Some("Broken HTTP: HTTP 502")
    );
    assert_eq!(
        state.view(now),
        UsageView::Sections(vec![
            UsageSection {
                title: "codex".to_owned(),
                updated: Some("updated 5m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "weekly".to_owned(),
                    value: "60% left".to_owned(),
                    reset: None,
                }],
            },
            UsageSection {
                title: "Work".to_owned(),
                updated: Some("updated 2m ago".to_owned()),
                rows: vec![UsageRow {
                    label: "monthly".to_owned(),
                    value: "75% left".to_owned(),
                    reset: None,
                }],
            },
        ])
    );
}
