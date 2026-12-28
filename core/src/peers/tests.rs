use super::*;

fn key() -> (SecretKey, String) {
    let (key, encoded) = SecretKey::generate().unwrap();
    (key, encoded.expose().to_owned())
}

fn server(name: &str, address: &str) -> BeamServerConfig {
    BeamServerConfig {
        name: name.to_owned(),
        address: address.to_owned(),
        fingerprint: key().0.fingerprint().to_string(),
        ..BeamServerConfig::default()
    }
}

/// What `Peers::new` says about these servers and a good key.
fn refused(beam_servers: Vec<BeamServerConfig>) -> String {
    let config = LinkConfig {
        key: Some(key().1),
        beam_servers,
    };
    Peers::new(&config).map(drop).unwrap_err()
}

#[test]
fn a_server_is_reached_at_its_own_address_when_it_has_one() {
    let (own, secret) = key();
    let tunnel = BeamServerConfig {
        server_address: Some("http://10.0.0.2:8096".into()),
        allow_http: true,
        ..server(" Den ", "https://beam.example.org")
    };
    let peers = Peers::new(&LinkConfig {
        key: Some(secret),
        beam_servers: vec![tunnel, server("Attic", "https://attic.example.org")],
    })
    .unwrap();
    assert_eq!(peers.public_key().unwrap().fingerprint(), own.fingerprint());
    let [den, attic] = peers.beam_servers() else {
        panic!("two servers");
    };
    assert_eq!(den.name(), "Den");
    assert_eq!(den.address().as_url().as_str(), "https://beam.example.org/");
    assert_eq!(
        den.server_address().as_url().as_str(),
        "http://10.0.0.2:8096/"
    );
    assert_eq!(attic.server_address(), attic.address());
}

#[test]
fn a_key_alone_is_enough_to_exchange_fingerprints() {
    let peers = Peers::new(&LinkConfig {
        key: Some(key().1),
        beam_servers: Vec::new(),
    })
    .unwrap();
    assert!(peers.public_key().is_some());
    assert!(
        Peers::new(&LinkConfig::default())
            .unwrap()
            .public_key()
            .is_none()
    );
}

#[test]
fn an_unusable_key_is_refused_without_quoting_it() {
    let err = Peers::new(&LinkConfig {
        key: Some("hunter2".into()),
        beam_servers: Vec::new(),
    })
    .map(drop)
    .unwrap_err();
    assert!(err.starts_with("WW_LINK_KEY"), "{err}");
    assert!(!err.contains("hunter2"), "{err}");

    let err = Peers::new(&LinkConfig {
        key: None,
        beam_servers: vec![server("Den", "https://beam.example.org")],
    })
    .map(drop)
    .unwrap_err();
    assert!(err.contains("without WW_LINK_KEY"), "{err}");
}

#[test]
fn an_incomplete_or_invalid_server_is_refused_by_name() {
    let good = || server("Den", "https://beam.example.org");
    type Edit = fn(&mut BeamServerConfig);
    let cases: [(Edit, &str); 8] = [
        (|s| s.address.clear(), "`address` is missing"),
        (|s| s.fingerprint.clear(), "`fingerprint` is missing"),
        (|s| s.fingerprint = "sha256:AB".into(), "`fingerprint`: "),
        (|s| s.address = "beam".into(), "`address`: "),
        (
            |s| s.address = "https://beam.example.org/app".into(),
            "`address`: ",
        ),
        (
            |s| s.address = "http://beam.example.org".into(),
            "allow_http",
        ),
        (
            |s| s.server_address = Some("http://10.0.0.2".into()),
            "`server_address`: ",
        ),
        (
            |s| s.server_address = Some(String::new()),
            "`server_address`: ",
        ),
    ];
    for (edit, said) in cases {
        let mut entry = good();
        edit(&mut entry);
        let err = refused(vec![entry]);
        assert!(err.contains("\"Den\"") && err.contains(said), "{err}");
    }
    let err = refused(vec![good(), server(" ", "https://attic.example.org")]);
    assert_eq!(err, "Beam server 2: `name` is missing");
    let err = refused(vec![server(&"x".repeat(101), "https://a.example.org")]);
    assert!(err.contains("longer than 100"), "{err}");
}

#[test]
fn a_duplicate_is_refused_by_what_repeats() {
    let first = server("Den", "https://beam.example.org");
    let other = || server("Attic", "https://attic.example.org");
    let cases = [
        (
            BeamServerConfig {
                name: "den".into(),
                ..other()
            },
            "`name`",
        ),
        (
            BeamServerConfig {
                fingerprint: first.fingerprint.clone(),
                ..other()
            },
            "`fingerprint`",
        ),
        (
            BeamServerConfig {
                // The same origin, spelled out.
                address: "https://BEAM.example.org:443/".into(),
                ..other()
            },
            "`address`",
        ),
        (
            BeamServerConfig {
                server_address: Some("https://beam.example.org".into()),
                ..other()
            },
            "`server_address`",
        ),
    ];
    for (second, member) in cases {
        let err = refused(vec![first.clone(), second]);
        assert!(
            err.contains(member) && err.contains("same as that of \"Den\""),
            "{err}"
        );
    }
}

#[test]
fn a_server_cannot_be_its_own_peer() {
    let (own, secret) = key();
    let err = Peers::new(&LinkConfig {
        key: Some(secret),
        beam_servers: vec![BeamServerConfig {
            fingerprint: own.fingerprint().to_string(),
            ..server("Den", "https://beam.example.org")
        }],
    })
    .map(drop)
    .unwrap_err();
    assert!(err.contains("this server's own"), "{err}");
}

#[test]
fn both_configuration_formats_read_and_refuse_a_misspelled_member() {
    let toml = "name = \"Den\"\nallow_http = true";
    let json = r#"{"name": "Den", "allow_http": true}"#;
    let from_toml: BeamServerConfig = toml::from_str(toml).unwrap();
    assert_eq!(
        from_toml,
        serde_json::from_str::<BeamServerConfig>(json).unwrap()
    );
    let err = toml::from_str::<BeamServerConfig>("adress = \"https://x\"").unwrap_err();
    assert!(err.to_string().contains("adress"), "{err}");
}
