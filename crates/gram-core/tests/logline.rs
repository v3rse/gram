//! The log line contract shared with the daemon logger (GRAM-52).

use std::time::Duration;

use gram_core::logline::{
    EventCode, Field, Flow, Level, LineError, LogEvent, accepted_line, format_line, parse_line,
};

#[test]
fn the_event_codes_are_a_closed_set() {
    let codes: Vec<_> = EventCode::ALL.iter().map(|code| code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "trigger",
            "read",
            "replace",
            "refused",
            "error",
            "setup",
            if cfg!(feature = "local-only") {
                "inference"
            } else {
                "provider"
            },
            "download",
            "update",
        ]
    );
}

#[test]
fn a_structured_line_round_trips_and_free_text_does_not() {
    let line = format_line(&LogEvent {
        time: "2026-12-02T18:04:00Z",
        level: Level::Info,
        code: EventCode::Trigger,
        fields: &[
            Field::flow(Flow::Fix),
            Field::count(1),
            Field::duration(Duration::from_millis(40)),
        ],
    })
    .unwrap();
    assert_eq!(
        line,
        "2026-12-02T18:04:00Z INFO trigger flow=fix count=1 duration=40ms"
    );
    assert_eq!(accepted_line(&line).as_deref(), Some(line.as_str()));

    let typed = "Yesterday I wrote to the bank about the missing transfer";
    assert!(parse_line(typed).is_none());
    assert!(parse_line(&format!("user text: {typed}")).is_none());
    assert!(
        parse_line("2026-12-02T18:04:00Z INFO addon did not answer").is_none(),
        "an event code outside the set is dropped"
    );
    assert!(parse_line("2026-12-02T18:04:00Z info trigger").is_none());
}

#[test]
fn the_report_parser_rejects_secret_shaped_app_ids() {
    let secret_values = [
        "sk-live-REPORTKEY9f3a2b1c0d",
        "AIzaSyD-ReportKey1234567890",
        "ghp_1234567890abcdefghij",
        "GRAM_OPENAI_API_KEY",
        "sk_test_known_key",
        "gsk_known_key",
        "sk-ant-known-key",
        "0123456789abcdef0123456789abcdef",
    ];
    for value in secret_values {
        let line = format!("2026-12-02T18:04:00Z ERROR error app={value}");
        assert!(parse_line(&line).is_none(), "{line}");
    }
}

#[test]
fn documented_shapes_parse_and_bad_times_do_not() {
    for line in [
        "2026-12-02T18:04:00Z INFO trigger flow=fix app=firefox count=1 duration=40ms",
        #[cfg(feature = "local-only")]
        "2026-12-02T19:04:00+01:00 WARN inference backend=local kind=timeout duration=1200ms",
        #[cfg(not(feature = "local-only"))]
        "2026-12-02T19:04:00+01:00 WARN provider provider=anthropic kind=timeout duration=1200ms",
        "2026-12-02T18:04:02.123Z ERROR error kind=replace_failed app=firefox toolkit=gtk",
        "2024-02-29T00:00:00Z INFO setup step=input-method result=ok",
        "2026-12-02T18:04:00.123456789Z DEBUG read app=org.mozilla.firefox bytes=0",
    ] {
        assert_eq!(accepted_line(line).as_deref(), Some(line), "{line}");
    }
    for line in [
        "2026-02-31T00:00:00Z INFO trigger",
        "2026-02-29T00:00:00Z INFO trigger",
        "2026-12-02 18:04:00Z INFO trigger",
        "2026-12-02T18:04:00z INFO trigger",
        "2026-12-02T24:04:00Z INFO trigger",
    ] {
        assert!(parse_line(line).is_none(), "{line}");
    }
}

#[test]
fn a_repeated_key_or_a_free_value_is_refused() {
    let event = LogEvent {
        time: "2026-12-02T18:04:00Z",
        level: Level::Info,
        code: EventCode::Replace,
        fields: &[Field::count(1), Field::count(2)],
    };
    assert_eq!(format_line(&event), Err(LineError::DuplicateKey));
    assert!(parse_line("2026-12-02T18:04:00Z INFO replace count=1 count=2").is_none());
    assert!(parse_line("2026-12-02T18:04:00Z INFO trigger note=Yesterday").is_none());
    assert!(
        format_line(&LogEvent {
            time: "not-a-time",
            level: Level::Info,
            code: EventCode::Update,
            fields: &[],
        })
        .is_err()
    );
}

#[test]
fn replace_reasons_round_trip_only_as_fixed_codes() {
    use gram_core::logline::ReplaceReason;

    let prefix = "2026-12-02T18:04:00Z INFO replace reason=";
    for &reason in ReplaceReason::ALL {
        let line = format_line(&LogEvent {
            time: "2026-12-02T18:04:00Z",
            level: Level::Info,
            code: EventCode::Replace,
            fields: &[Field::reason(reason)],
        })
        .unwrap();
        let token = line.strip_prefix(prefix).unwrap();
        assert!(token.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        assert_eq!(accepted_line(&line).as_deref(), Some(line.as_str()));
    }
    // Even a single word that passes the general label grammar is private.
    for value in [
        "private",
        "user_text",
        "42",
        "offset_3",
        "selection_timeout_extra",
        "I’ve",
        "two words",
    ] {
        assert!(parse_line(&format!("{prefix}{value}")).is_none());
    }
}
