use std::env;

use super::{
    ConfigError,
    file::{FileConfig, FileLink, FileMatrix, FileNotifications, FileSmtp},
    models::{
        AuthConfig, CameoConfig, ClientCredential, Config, DatabaseConfig, ImportConfig,
        JobsConfig, LinkConfig, MatrixConfig, NotificationsConfig, OidcConfig, ServerConfig,
        SmtpConfig, SmtpSecurity,
    },
};
use crate::auth::oidc::ClientKey;
use crate::notifications::Channels;
use crate::peers::Peers;

/// Required value: environment variable, else config file, else error.
fn require(key: &'static str, file: Option<String>) -> Result<String, ConfigError> {
    env::var(key)
        .ok()
        .or(file)
        .ok_or(ConfigError::MissingEnvVar(key))
}

/// An optional variable's environment value, where an empty one counts as
/// unset so that the config file's value still applies.
///
/// Compose passes optional variables through as `${VAR:-}`, so an unset one
/// reaches the container as an empty string; reading that as a value would
/// hide the mounted config file's setting.
fn env_value(key: &str) -> Option<String> {
    non_empty(env::var(key).ok())
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// Optional string: environment variable, else config file, else default.
fn optional(key: &str, file: Option<String>, default: &str) -> String {
    env_value(key)
        .or(file)
        .unwrap_or_else(|| default.to_string())
}

/// Optional string with no default: environment variable, else config file.
/// An empty value counts as unset in either layer.
fn optional_opt(key: &str, file: Option<String>) -> Option<String> {
    non_empty(env_value(key).or(file))
}

/// Optional u64: environment variable, else config file, else default.
fn optional_u64(key: &str, file: Option<u64>, default: u64) -> u64 {
    env_value(key)
        .and_then(|v| v.parse().ok())
        .or(file)
        .unwrap_or(default)
}

/// The operator listener's address. Unlike every other optional variable, an
/// explicitly empty `WW_METRICS_BIND` is a value: it disables the listener,
/// even over the config file's address.
fn metrics_bind(env_value: Option<String>, file: Option<String>) -> String {
    env_value
        .or(file)
        .unwrap_or_else(|| "0.0.0.0:9095".to_string())
}

/// Parse a comma-separated list from the env, falling back to the file value,
/// then to an empty list. An empty env value counts as unset.
fn parse_csv(env_value: Option<&str>, file_value: Option<Vec<String>>) -> Vec<String> {
    if let Some(raw) = env_value.filter(|v| !v.trim().is_empty()) {
        return raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    file_value.unwrap_or_default()
}

/// The one credential Stacks has at the identity provider.
fn client_credential(
    secret: Option<String>,
    key: Option<String>,
) -> Result<ClientCredential, ConfigError> {
    match (secret, key) {
        (Some(secret), None) => Ok(ClientCredential::Secret(secret)),
        (None, Some(key)) => match ClientKey::from_pem(&key) {
            Ok(_) => Ok(ClientCredential::Key(key)),
            Err(e) => Err(ConfigError::Invalid(format!("WW_OIDC_CLIENT_KEY: {e}"))),
        },
        (Some(_), Some(_)) => Err(ConfigError::Invalid(
            "WW_OIDC_CLIENT_SECRET and WW_OIDC_CLIENT_KEY are both set: keep the one the \
             provider knows this client by"
                .to_string(),
        )),
        (None, None) => Err(ConfigError::MissingEnvVar(
            "WW_OIDC_CLIENT_SECRET (or WW_OIDC_CLIENT_KEY)",
        )),
    }
}

/// Reject a CORS allowlist that would expose sessions to every site.
///
/// The session is a cookie, so the API answers cross-origin requests with
/// credentials; the Fetch standard forbids that for a wildcard origin, and
/// echoing any origin instead would let every site act as the signed-in user.
fn validate_cors(origins: &[String]) -> Result<(), ConfigError> {
    if origins.iter().any(|o| o == "*") {
        return Err(ConfigError::Invalid(
            "WW_CORS_ALLOWED_ORIGINS cannot be `*`: sessions are cookies, so list each origin"
                .to_string(),
        ));
    }
    Ok(())
}

/// The channels notifications go through. One is configured when any of its
/// variables is set, and then has to be whole: half a configuration is a
/// mistake, not a choice.
fn notifications(file: FileNotifications) -> Result<NotificationsConfig, ConfigError> {
    let config = NotificationsConfig {
        matrix: matrix(file.matrix)?,
        smtp: smtp(file.smtp)?,
    };
    Channels::new(&config).map_err(ConfigError::Invalid)?;
    Ok(config)
}

fn matrix(file: FileMatrix) -> Result<Option<MatrixConfig>, ConfigError> {
    let homeserver_url = optional_opt("WW_MATRIX_HOMESERVER_URL", file.homeserver_url);
    let access_token = optional_opt("WW_MATRIX_ACCESS_TOKEN", file.access_token);
    let id_claim = optional_opt("WW_MATRIX_ID_CLAIM", file.id_claim);
    match (homeserver_url, access_token, id_claim) {
        (None, None, None) => Ok(None),
        (Some(homeserver_url), Some(access_token), Some(id_claim)) => Ok(Some(MatrixConfig {
            homeserver_url,
            access_token,
            id_claim,
        })),
        _ => Err(ConfigError::Invalid(
            "WW_MATRIX_HOMESERVER_URL, WW_MATRIX_ACCESS_TOKEN and WW_MATRIX_ID_CLAIM go \
             together: set all three, or none"
                .to_string(),
        )),
    }
}

fn smtp(file: FileSmtp) -> Result<Option<SmtpConfig>, ConfigError> {
    let host = optional_opt("WW_SMTP_HOST", file.host);
    let from = optional_opt("WW_SMTP_FROM", file.from);
    let port = optional_opt("WW_SMTP_PORT", file.port.map(|p| p.to_string()));
    let security = optional_opt("WW_SMTP_SECURITY", file.security);
    let username = optional_opt("WW_SMTP_USERNAME", file.username);
    let password = optional_opt("WW_SMTP_PASSWORD", file.password);
    let (host, from) = match (host, from) {
        (Some(host), Some(from)) => (host, from),
        // The other variables have defaults a deployment may pass through.
        (None, None) if username.is_none() && password.is_none() => return Ok(None),
        _ => {
            return Err(ConfigError::Invalid(
                "WW_SMTP_HOST and WW_SMTP_FROM go together: set both to send email, or no \
                 WW_SMTP_* variable"
                    .to_string(),
            ));
        }
    };
    let credentials = match (username, password) {
        (Some(username), Some(password)) => Some((username, password)),
        (None, None) => None,
        _ => {
            return Err(ConfigError::Invalid(
                "WW_SMTP_USERNAME and WW_SMTP_PASSWORD go together: set both or neither"
                    .to_string(),
            ));
        }
    };
    let security = match security.as_deref() {
        None | Some("starttls") => SmtpSecurity::Starttls,
        Some("tls") => SmtpSecurity::Tls,
        Some("none") => SmtpSecurity::None,
        Some(other) => {
            return Err(ConfigError::Invalid(format!(
                "WW_SMTP_SECURITY: {other:?} is not starttls, tls or none"
            )));
        }
    };
    let port =
        match port {
            None => security.default_port(),
            Some(port) => port.parse().ok().filter(|p| *p != 0).ok_or_else(|| {
                ConfigError::Invalid(format!("WW_SMTP_PORT: {port:?} is no port"))
            })?,
        };
    Ok(Some(SmtpConfig {
        host,
        port,
        security,
        credentials,
        from,
    }))
}

/// This server's link key and the Beam servers it trusts. `servers`, the
/// variable's value, holds the whole list as JSON, and replaces the file's.
fn link(file: FileLink, servers: Option<&str>) -> Result<LinkConfig, ConfigError> {
    let beam_servers = match servers {
        Some(json) => serde_json::from_str(json).map_err(|e| {
            ConfigError::Invalid(format!("WW_BEAM_SERVERS is not a list of servers: {e}"))
        })?,
        None => file.beam_servers,
    };
    let config = LinkConfig {
        key: optional_opt("WW_LINK_KEY", file.key),
        beam_servers,
    };
    Peers::new(&config).map_err(ConfigError::Invalid)?;
    Ok(config)
}

/// Build the configuration, layering environment variables over `config.toml`.
pub fn build(file: FileConfig) -> Result<Config, ConfigError> {
    let cors_allowed_origins = parse_csv(
        env::var("WW_CORS_ALLOWED_ORIGINS").ok().as_deref(),
        file.server.cors_allowed_origins,
    );
    validate_cors(&cors_allowed_origins)?;
    let notifications = notifications(file.notifications)?;
    let link = link(file.link, env_value("WW_BEAM_SERVERS").as_deref())?;
    Ok(Config {
        notifications,
        link,
        database: DatabaseConfig {
            url: require("WW_DATABASE_URL", file.database.url)?,
        },
        auth: AuthConfig {
            session_ttl_secs: optional_u64(
                "WW_SESSION_TTL_SECS",
                file.auth.session_ttl_secs,
                2_592_000,
            ),
            admin_emails: parse_csv(
                env::var("WW_ADMIN_EMAILS").ok().as_deref(),
                file.auth.admin_emails,
            )
            .into_iter()
            .map(|e| e.to_ascii_lowercase())
            .collect(),
        },
        server: ServerConfig {
            bind: optional("WW_BIND", file.server.bind, "0.0.0.0:8095"),
            log_level: optional("WW_LOG_LEVEL", file.server.log_level, "info"),
            cors_allowed_origins,
            metrics_bind: metrics_bind(env::var("WW_METRICS_BIND").ok(), file.server.metrics_bind),
            metrics_token: optional_opt("WW_METRICS_TOKEN", file.server.metrics_token),
            trusted_proxy_hops: optional_u64(
                "WW_TRUSTED_PROXY_HOPS",
                file.server.trusted_proxy_hops,
                1,
            ),
            rate_limit_per_minute: optional_u64(
                "WW_RATE_LIMIT_PER_MINUTE",
                file.server.rate_limit_per_minute,
                600,
            ),
        },
        cameo: CameoConfig {
            tmdb_api_key: require("WW_TMDB_API_KEY", file.cameo.tmdb_api_key)?,
            connect_timeout_secs: optional_u64(
                "WW_METADATA_CONNECT_TIMEOUT_SECS",
                file.cameo.connect_timeout_secs,
                3,
            ),
            request_timeout_secs: optional_u64(
                "WW_METADATA_REQUEST_TIMEOUT_SECS",
                file.cameo.request_timeout_secs,
                10,
            ),
            tmdb_base_url: optional_opt("WW_TMDB_BASE_URL", file.cameo.tmdb_base_url),
            anilist_base_url: optional_opt("WW_ANILIST_BASE_URL", file.cameo.anilist_base_url),
        },
        imports: ImportConfig {
            max_file_bytes: optional_u64(
                "WW_IMPORT_MAX_BYTES",
                file.imports.max_file_bytes,
                10 * 1024 * 1024,
            ),
        },
        jobs: JobsConfig {
            completed_retention_days: optional_u64(
                "WW_JOB_RETENTION_DAYS",
                file.jobs.completed_retention_days,
                JobsConfig::default().completed_retention_days,
            ),
            failed_retention_days: optional_u64(
                "WW_FAILED_JOB_RETENTION_DAYS",
                file.jobs.failed_retention_days,
                JobsConfig::default().failed_retention_days,
            ),
        },
        oidc: OidcConfig {
            issuer: require("WW_OIDC_ISSUER", file.oidc.issuer)?,
            client_id: require("WW_OIDC_CLIENT_ID", file.oidc.client_id)?,
            credential: client_credential(
                optional_opt("WW_OIDC_CLIENT_SECRET", file.oidc.client_secret),
                optional_opt("WW_OIDC_CLIENT_KEY", file.oidc.client_key),
            )?,
            redirect_uri: require("WW_OIDC_REDIRECT_URI", file.oidc.redirect_uri)?,
            internal_issuer: optional_opt("WW_OIDC_INTERNAL_ISSUER", file.oidc.internal_issuer),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wildcard_cors_origin_is_rejected() {
        assert!(validate_cors(&["https://app.example".into()]).is_ok());
        assert!(validate_cors(&[]).is_ok());
        let err = validate_cors(&["*".into()]).unwrap_err();
        assert!(err.to_string().contains("cannot be `*`"));
    }

    #[test]
    fn a_setting_prefers_env_then_file_then_default() {
        // `PATH` is set in every test environment; the other key never is.
        // It deliberately lacks the `WW_` prefix: `scripts/check-env-docs`
        // treats every quoted `WW_*` literal here as a documented setting.
        let path = env::var("PATH").expect("PATH is set");
        assert_eq!(optional("PATH", Some("file".into()), "default"), path);
        let unset = "STACKS_TEST_NEVER_SET_LOG_LEVEL";
        assert_eq!(optional(unset, Some("debug".into()), "info"), "debug");
        assert_eq!(optional(unset, None, "info"), "info");
    }

    #[test]
    fn csv_parsing_prefers_env_and_trims() {
        assert_eq!(
            parse_csv(Some("a@x.com, b@y.com ,"), None),
            vec!["a@x.com", "b@y.com"]
        );
        // Env wins over the file value.
        assert_eq!(
            parse_csv(Some("only"), Some(vec!["ignored".into()])),
            vec!["only"]
        );
        // Falls back to the file value, then to empty.
        assert_eq!(parse_csv(None, Some(vec!["f".into()])), vec!["f"]);
        assert!(parse_csv(None, None).is_empty());
        // An empty env value is unset, so the file value still applies.
        assert_eq!(parse_csv(Some(""), Some(vec!["f".into()])), vec!["f"]);
        assert_eq!(parse_csv(Some(" "), Some(vec!["f".into()])), vec!["f"]);
    }

    #[test]
    fn an_empty_env_value_does_not_hide_the_file_value() {
        // Compose's `${VAR:-}` hands an unset variable over as "".
        assert_eq!(non_empty(Some(String::new())), None);
        assert_eq!(non_empty(Some("  ".into())), None);
        assert_eq!(non_empty(Some("x".into())).as_deref(), Some("x"));
        // `env_value` applies that filter to the real environment.
        let unset = "STACKS_TEST_NEVER_SET_BASE_URL";
        assert_eq!(env_value(unset), None);
        let file = || Some("http://file.example".to_string());
        assert_eq!(optional_opt(unset, file()), file());
        assert_eq!(optional_opt(unset, Some(" ".into())), None);
        assert_eq!(optional(unset, file(), "default"), "http://file.example");
        assert_eq!(optional_u64(unset, Some(7), 1), 7);
    }

    /// A config file holding every required value.
    fn required() -> FileConfig {
        let mut file = FileConfig::default();
        file.database.url = Some("postgres://db".into());
        file.cameo.tmdb_api_key = Some("k".into());
        file.oidc.issuer = Some("https://idp.example".into());
        file.oidc.client_id = Some("stacks".into());
        file.oidc.client_secret = Some("s".into());
        file.oidc.redirect_uri = Some("https://stacks.example/auth/callback".into());
        file
    }

    /// [`build`] with `[notifications]` as `toml` has it.
    fn with_notifications(toml: &str) -> Result<NotificationsConfig, String> {
        let mut file = required();
        file.notifications = toml::from_str(toml).unwrap();
        build(file)
            .map(|config| config.notifications)
            .map_err(|e| e.to_string())
    }

    const MATRIX: &str = r#"
        [matrix]
        homeserver_url = "https://matrix.example.org"
        access_token = "syt_secret"
        id_claim = "matrix_id"
    "#;

    #[test]
    fn either_both_or_no_channel_can_be_configured() {
        assert_eq!(with_notifications("").unwrap(), Default::default());
        let config = with_notifications(MATRIX).unwrap();
        assert_eq!(config.matrix.unwrap().id_claim, "matrix_id");
        assert_eq!(config.smtp, None);

        let smtp = |rest: &str| {
            with_notifications(&format!(
                "[smtp]\nhost = \"mail.example.org\"\nfrom = \"Stacks <s@example.org>\"\n{rest}"
            ))
            .map(|config| config.smtp.unwrap())
        };
        let default = smtp("").unwrap();
        assert_eq!(default.security, SmtpSecurity::Starttls);
        assert_eq!((default.port, default.credentials), (587, None));
        assert_eq!(smtp("security = \"tls\"").unwrap().port, 465);
        assert_eq!(smtp("security = \"none\"").unwrap().port, 25);
        let given = smtp("port = 2525\nusername = \"u\"\npassword = \"p\"").unwrap();
        assert_eq!(given.port, 2525);
        assert_eq!(given.credentials, Some(("u".into(), "p".into())));
        for (rest, named) in [
            ("username = \"u\"", "WW_SMTP_PASSWORD"),
            ("security = \"ssl\"", "WW_SMTP_SECURITY"),
            ("port = 0", "WW_SMTP_PORT"),
        ] {
            let err = smtp(rest).unwrap_err();
            assert!(err.contains(named), "{err}");
        }
    }

    #[test]
    fn half_a_channel_is_refused_by_name_and_without_its_secret() {
        for (toml, named) in [
            (
                "[matrix]\naccess_token = \"syt_secret\"",
                "WW_MATRIX_ID_CLAIM",
            ),
            ("[smtp]\nhost = \"mail.example.org\"", "WW_SMTP_FROM"),
            ("[smtp]\npassword = \"syt_secret\"", "WW_SMTP_HOST"),
            (
                "[smtp]\nhost = \"mail.example.org\"\nfrom = \"nobody\"",
                "WW_SMTP_FROM",
            ),
            (
                &MATRIX.replace("https://", "ftp://"),
                "WW_MATRIX_HOMESERVER_URL",
            ),
        ] {
            let err = with_notifications(toml).unwrap_err();
            assert!(err.contains(named), "{err}");
            assert!(!err.contains("syt_secret"), "{err}");
        }
    }

    #[test]
    fn an_unusable_beam_server_stops_the_start_by_name() {
        let mut file = required();
        file.link = toml::from_str("[[beam_servers]]\nname = \"den\"").unwrap();
        let err = build(file).unwrap_err().to_string();
        assert!(err.contains("WW_LINK_KEY"), "{err}");
        assert!(build(required()).unwrap().link.beam_servers.is_empty());
    }

    #[test]
    fn the_variable_replaces_the_files_beam_servers() {
        let entry = |name: &str| {
            let (address, print) = (format!("https://{name}.example"), "0".repeat(64));
            serde_json::json!({"name": name, "address": address, "fingerprint": format!("sha256:{print}")})
        };
        let (_, key) = stacks_link::SecretKey::generate().unwrap();
        let file = || FileLink {
            key: Some(key.expose().to_owned()),
            beam_servers: serde_json::from_value(serde_json::json!([entry("filed")])).unwrap(),
        };
        let name = |servers| link(file(), servers).unwrap().beam_servers[0].name.clone();
        assert_eq!(name(None), "filed");
        let list = serde_json::json!([entry("den")]).to_string();
        assert_eq!(name(Some(&list)), "den");
        assert!(link(file(), Some("[]")).unwrap().beam_servers.is_empty());
        let err = link(file(), Some("den")).unwrap_err().to_string();
        assert!(
            err.contains("WW_BEAM_SERVERS is not a list of servers"),
            "{err}"
        );
    }

    #[test]
    fn exactly_one_client_credential_is_accepted() {
        // The PKCS #8 header of an Ed25519 key, then 32 zero bytes.
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEI{}\n-----END PRIVATE KEY-----",
            "A".repeat(43)
        );
        let with = |secret: Option<&str>, key: Option<&str>| {
            let mut file = required();
            file.oidc.client_secret = secret.map(Into::into);
            file.oidc.client_key = key.map(Into::into);
            build(file).map(|config| config.oidc.credential)
        };
        assert!(matches!(
            with(Some("s"), None),
            Ok(ClientCredential::Secret(s)) if s == "s"
        ));
        assert!(matches!(
            with(None, Some(&pem)),
            Ok(ClientCredential::Key(k)) if k == pem
        ));
        // Compose hands an unset variable over as "".
        assert!(with(Some(""), Some(&pem)).is_ok());
        for (secret, key, named) in [
            (Some("s"), Some(pem.as_str()), "both set"),
            (None, None, "WW_OIDC_CLIENT_KEY"),
            (None, Some("not a key"), "WW_OIDC_CLIENT_KEY"),
        ] {
            let err = with(secret, key).unwrap_err().to_string();
            assert!(err.contains(named), "{err}");
        }
    }

    #[test]
    fn an_empty_metrics_bind_disables_the_listener() {
        let file = || Some("127.0.0.1:9100".to_string());
        // Explicitly empty is a value, even over the file's address.
        assert_eq!(metrics_bind(Some(String::new()), file()), "");
        assert_eq!(metrics_bind(None, file()), "127.0.0.1:9100");
        assert_eq!(metrics_bind(None, None), "0.0.0.0:9095");
        assert_eq!(
            metrics_bind(Some("[::1]:9095".into()), file()),
            "[::1]:9095"
        );
    }
}
