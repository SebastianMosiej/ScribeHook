use scribehook_core::destination::*;
use scribehook_core::limits;
use scribehook_core::secrets::SecretKey;
use scribehook_core::settings::{Settings, load};

fn id(s: &str) -> DestinationId {
    DestinationId::new(s).unwrap()
}

fn url(s: &str) -> url::Url {
    url::Url::parse(s).unwrap()
}

#[test]
fn presets_table() {
    let p = DestinationKind::Generic.preset();
    assert_eq!(
        (p.payload_format, p.auth, p.expected_hosts),
        (PayloadFormat::ScribeHookV1, AuthMode::Hmac, &[][..])
    );
    let p = DestinationKind::Make.preset();
    assert_eq!(
        (p.payload_format, p.auth, p.expected_hosts),
        (
            PayloadFormat::ScribeHookV1,
            AuthMode::None,
            &["make.com"][..]
        )
    );
    let p = DestinationKind::Zapier.preset();
    assert_eq!(
        (p.payload_format, p.auth, p.expected_hosts),
        (
            PayloadFormat::ScribeHookV1,
            AuthMode::None,
            &["hooks.zapier.com"][..]
        )
    );
    let p = DestinationKind::N8n.preset();
    assert_eq!(
        (p.payload_format, p.auth, p.expected_hosts),
        (PayloadFormat::ScribeHookV1, AuthMode::Hmac, &[][..])
    );
    let chat = [
        (
            DestinationKind::Discord,
            PayloadFormat::DiscordV1,
            &["discord.com", "discordapp.com"][..],
        ),
        (
            DestinationKind::Slack,
            PayloadFormat::SlackV1,
            &["hooks.slack.com"][..],
        ),
        (
            DestinationKind::Teams,
            PayloadFormat::TeamsCardV1,
            &["logic.azure.com", "api.powerplatform.com"][..],
        ),
    ];
    for (kind, format, hosts) in chat {
        let p = kind.preset();
        assert_eq!(
            (p.payload_format, p.auth, p.expected_hosts),
            (format, AuthMode::None, hosts)
        );
    }
    assert_eq!(DestinationKind::ALL.len(), 7);
}

#[test]
fn a_destination_waits_30_seconds_unless_told_and_within_its_range() {
    let mut d = Destination::from_preset(id("a"), DestinationKind::N8n, "a");
    assert_eq!(d.timeout().as_secs(), 30);
    d.timeout_secs = 300;
    assert_eq!(d.timeout().as_secs(), 300);
    assert!(
        *limits::TIMEOUT_SECS.start() >= 20,
        "longer than connecting"
    );
    d.timeout_secs = 0;
    assert_eq!(d.timeout().as_secs(), *limits::TIMEOUT_SECS.start());
    d.timeout_secs = 100_000;
    assert_eq!(d.timeout().as_secs(), *limits::TIMEOUT_SECS.end());
}

#[test]
fn a_destination_saved_before_the_wait_existed_waits_30_seconds() {
    let json =
        r#"{"id":"a","kind":"n8n","name":"a","payload_format":"scribehook_v1","auth":"none"}"#;
    let d: Destination = serde_json::from_str(json).unwrap();
    assert_eq!(d.timeout_secs, DEFAULT_TIMEOUT_SECS);
}

#[test]
fn from_preset_copies_preset() {
    let d = Destination::from_preset(id("make-1"), DestinationKind::Make, "My Make");
    assert_eq!(d.id, id("make-1"));
    assert_eq!(d.kind, DestinationKind::Make);
    assert_eq!(d.name, "My Make");
    assert_eq!(d.payload_format, PayloadFormat::ScribeHookV1);
    assert_eq!(d.auth, AuthMode::None);
}

#[test]
fn host_matches_suffix() {
    assert!(host_matches(
        DestinationKind::Make,
        &url("https://hook.eu2.make.com/x")
    ));
    assert!(host_matches(
        DestinationKind::Make,
        &url("https://make.com/x")
    ));
    assert!(host_matches(
        DestinationKind::Make,
        &url("https://HOOK.Make.COM/x")
    ));
    assert!(!host_matches(
        DestinationKind::Make,
        &url("https://example.com")
    ));
    assert!(!host_matches(
        DestinationKind::Make,
        &url("https://evilmake.com")
    ));
    assert!(host_matches(
        DestinationKind::Generic,
        &url("https://anything.example")
    ));
    assert!(host_matches(
        DestinationKind::Zapier,
        &url("https://hooks.zapier.com/h")
    ));
    assert!(!host_matches(
        DestinationKind::Zapier,
        &url("https://zapier.com/h")
    ));
}

#[test]
fn default_settings_have_one_generic_active_destination() {
    let s = Settings::default();
    assert_eq!(s.destinations.len(), 1);
    let d = &s.destinations[0];
    assert_eq!(d.id, DestinationId::default_id());
    assert_eq!(d.id.as_str(), "default");
    assert_eq!(d.kind, DestinationKind::Generic);
    assert_eq!(d.name, "Default");
    assert_eq!(
        *d,
        Destination::from_preset(id("default"), DestinationKind::Generic, "Default")
    );
    assert_eq!(s.active_destination, id("default"));
}

#[test]
fn old_settings_without_destinations_load_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("settings.json");
    std::fs::write(&p, r#"{"schema_version":1,"hotkey":"F13"}"#).unwrap();
    let s = load(&p).unwrap();
    assert_eq!(s.hotkey, "F13");
    assert_eq!(s.destinations, Settings::default().destinations);
    assert_eq!(s.active_destination, id("default"));
}

#[test]
fn destination_secret_accounts() {
    assert_eq!(
        SecretKey::DestinationUrl(id("make-1")).account(),
        "destination:make-1:url"
    );
    assert_eq!(
        SecretKey::DestinationSecret(id("make-1")).account(),
        "destination:make-1:secret"
    );
}

#[test]
fn destination_id_rejects_colon_and_uppercase() {
    for bad in ["", "a:b", "Make", "-x", "a b", "zażółć", &"a".repeat(33)] {
        assert!(DestinationId::new(bad).is_none(), "{bad:?}");
    }
    for ok in ["default", "make-1", "0", &"a".repeat(32)] {
        assert!(DestinationId::new(ok).is_some(), "{ok:?}");
    }
    assert!(serde_json::from_str::<DestinationId>("\"a:b\"").is_err());
    assert_eq!(
        serde_json::from_str::<DestinationId>("\"make-1\"").unwrap(),
        id("make-1")
    );
    assert_eq!(serde_json::to_string(&id("make-1")).unwrap(), "\"make-1\"");
}

#[test]
fn destination_serde_is_stable() {
    let mut d = Destination::from_preset(id("make-1"), DestinationKind::Make, "Make");
    assert_eq!(
        serde_json::to_string(&d).unwrap(),
        r#"{"id":"make-1","kind":"make","name":"Make","payload_format":"scribehook_v1","auth":"none","timeout_secs":30,"follow_redirects":false}"#
    );
    d.auth = AuthMode::HeaderToken {
        header: "x-make-apikey".into(),
    };
    let json = r#"{"id":"make-1","kind":"make","name":"Make","payload_format":"scribehook_v1","auth":{"header_token":{"header":"x-make-apikey"}},"timeout_secs":30,"follow_redirects":false}"#;
    assert_eq!(serde_json::to_string(&d).unwrap(), json);
    assert_eq!(serde_json::from_str::<Destination>(json).unwrap(), d);
    assert_eq!(serde_json::to_string(&AuthMode::Hmac).unwrap(), "\"hmac\"");
    for (k, s) in [
        (DestinationKind::Generic, "generic"),
        (DestinationKind::Zapier, "zapier"),
        (DestinationKind::N8n, "n8n"),
    ] {
        assert_eq!(serde_json::to_string(&k).unwrap(), format!("\"{s}\""));
    }
}

/// Exhaustive on purpose (no wildcard): a new variant forces an edit here and in `ALL`.
fn variant_index(k: DestinationKind) -> usize {
    match k {
        DestinationKind::Generic => 0,
        DestinationKind::Make => 1,
        DestinationKind::Zapier => 2,
        DestinationKind::N8n => 3,
        DestinationKind::Discord => 4,
        DestinationKind::Slack => 5,
        DestinationKind::Teams => 6,
    }
}

#[test]
fn all_lists_every_variant_exactly_once() {
    let mut seen = [0; 7];
    for k in DestinationKind::ALL {
        seen[variant_index(k)] += 1;
    }
    assert_eq!(seen, [1; 7]);
}

#[test]
fn kind_names_match_serde() {
    for k in DestinationKind::ALL {
        assert_eq!(
            serde_json::to_string(&k).unwrap(),
            format!("\"{}\"", k.as_str())
        );
        assert_eq!(k.as_str().parse::<DestinationKind>(), Ok(k));
    }
    assert!("nope".parse::<DestinationKind>().is_err());
    assert!("Make".parse::<DestinationKind>().is_err());
}

#[test]
fn destination_id_parse_and_display() {
    let parsed = "make-1".parse::<DestinationId>().unwrap();
    assert_eq!(parsed, id("make-1"));
    assert_eq!(parsed.to_string(), "make-1");
    assert!("Bad:Id".parse::<DestinationId>().is_err());
    assert!(id("a") < id("b"));
}

#[test]
fn host_matches_edge_cases() {
    assert!(host_matches(
        DestinationKind::Make,
        &url("https://hook.make.com./x")
    ));
    assert!(host_matches(
        DestinationKind::Make,
        &url("https://make.com:8443/x")
    ));
    assert!(!host_matches(
        DestinationKind::Make,
        &url("https://1.2.3.4/x")
    ));
}

#[test]
fn an_invalid_destination_id_in_settings_keeps_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("settings.json");
    let original = r#"{"hotkey":"F13","active_destination":"Bad:Id"}"#;
    std::fs::write(&p, original).unwrap();
    let loaded = scribehook_core::settings::load_or_recover(&p).unwrap();
    assert_eq!(
        loaded.settings.active_destination,
        DestinationId::default_id()
    );
    assert_eq!(loaded.settings.hotkey, "F13");
    assert_eq!(loaded.skipped, vec!["active_destination"]);
    let copy = loaded.copy.expect("a copy");
    assert!(
        copy.file_name()
            .unwrap()
            .to_string_lossy()
            .contains(".corrupt-")
    );
    assert_eq!(std::fs::read_to_string(copy).unwrap(), original);
}
