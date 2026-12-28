//! The `stacks-api` server.
//!
//! With `generate-link-key` it only prints a new link key and exits.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use api::app::{self, App, Settings};
use api::ops::Operator;
use color_eyre::eyre::{Result, WrapErr, eyre};
use kynos::server::Server;
use kynos::server::shutdown::Shutdown;
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use migration::MigratorTrait;
use stacks_core::auth::oidc::OidcProvider;
use stacks_core::auth::{AuthError, AuthService};
use stacks_core::jobs::{JobContext, JobRunner};
use stacks_core::notifications::Channels;
use stacks_core::peers::{CHECK_INTERVAL, Peers};
use stacks_core::streaming::Availability;
use stacks_core::streaming::availability::Pace;
use stacks_core::streaming::beam::Beam;
use stacks_core::streaming::sender::{SEND_INTERVAL, Sender};
use stacks_link::{KeyError, SecretKey};
use tokio_util::sync::CancellationToken;
use tracing::info;
use tracing_subscriber::{EnvFilter, fmt};

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    color_eyre::install()?;
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("generate-link-key") => {
            print!("{}", new_link_key()?);
            return Ok(());
        }
        Some(other) => {
            return Err(eyre!(
                "unknown command {other:?}: run stacks-api alone to serve, or with \
                 generate-link-key"
            ));
        }
    }

    // Logging starts once the configuration is known, so its `log_level`
    // (`WW_LOG_LEVEL` over config.toml) sets the filter. A configuration
    // error is reported by color-eyre instead.
    let config = stacks_core::config::load()?;
    fmt()
        .with_env_filter(log_filter(&config.server.log_level))
        .json()
        .init();

    info!(bind = %config.server.bind, "starting stacks-api");

    let (prometheus, metadata) = with_metrics(|| {
        stacks_core::media::build_metadata_provider(&config)
            .map_err(|e| eyre!("metadata provider: {e}"))
    })?;

    let db = stacks_core::db::connect(&config.database.url).await?;
    migration::Migrator::up(&db, None)
        .await
        .wrap_err("database migration failed")?;

    let channels =
        Channels::new(&config.notifications).map_err(|e| eyre!("notification channels: {e}"))?;
    let channels = Arc::new(channels);
    let peers = Peers::new(&config.link).map_err(|e| eyre!("Beam servers: {e}"))?;
    let peers = Arc::new(peers);
    if let Some(key) = peers.public_key() {
        info!(fingerprint = %key.fingerprint(), "this server's link key");
    }
    let matrix = config.notifications.matrix.as_ref();
    let matrix_id_claim = matrix.map(|m| m.id_claim.clone());
    let oidc = stacks_core::auth::service::oidc_provider(&config.oidc, matrix_id_claim)
        .map_err(|e| eyre!("OIDC provider: {e}"))?;
    check_sign_in(&oidc).await?;
    let auth = Arc::new(AuthService::new(
        db.clone(),
        config.auth.clone(),
        Arc::new(oidc),
    ));

    // The runner stops claiming as soon as a termination signal arrives,
    // rather than when the API drain ends, and hands its jobs back.
    let stop_jobs = CancellationToken::new();
    tokio::spawn(cancel_on_signal(stop_jobs.clone()));
    let runner = tokio::spawn(
        JobRunner::new(
            JobContext::new(db.clone(), metadata.clone())
                .with_channels(channels.clone())
                .with_peers(peers.clone()),
        )
        .with_retention(config.jobs)
        .run(Duration::from_secs(10), stop_jobs.clone()),
    );

    // A peer that is down is found out here, beside the server and not before
    // it.
    tokio::spawn({
        let (peers, db, stop) = (peers.clone(), db.clone(), stop_jobs.clone());
        async move { peers.watch(&db, CHECK_INTERVAL, stop).await }
    });

    // What users watch goes to their linked servers within seconds.
    let beam = Arc::new(Beam::new(peers.clone()));
    let sender = Sender::new(db.clone(), peers.clone(), beam.clone());
    tokio::spawn(sender.run(SEND_INTERVAL, stop_jobs.clone()));
    let availability = Availability::new(peers.clone(), beam, Pace::default());

    if !config.server.metrics_bind.trim().is_empty() {
        let addr: SocketAddr = config
            .server
            .metrics_bind
            .parse()
            .wrap_err("WW_METRICS_BIND is not an address")?;
        let operator = Operator {
            prometheus,
            token: config.server.metrics_token.clone(),
        };
        let service = app::internal_router().build(operator)?;
        let server = Server::new(service).bind(addr).prepare().await?;
        info!(addr = %addr, "serving /metrics");
        tokio::spawn(async move {
            if let Err(e) = server.serve().await {
                tracing::error!(error = %e, "the metrics listener stopped");
            }
        });
    }

    let settings = Settings::from_config(&config);
    let addr: SocketAddr = config
        .server
        .bind
        .parse()
        .wrap_err("WW_BIND is not an address")?;
    let service = app::router(&settings).build(App {
        db,
        metadata,
        auth,
        channels,
        peers,
        availability: Arc::new(availability),
        settings: Arc::new(settings),
    })?;
    let server = Server::new(service)
        .bind(addr)
        .graceful_shutdown(Shutdown::signals())
        .shutdown_timeout(Duration::from_secs(20))
        .prepare()
        .await?;
    info!(addr = %addr, "serving the API");
    let served = server.serve().await;
    stop_jobs.cancel();
    if tokio::time::timeout(RUNNER_STOP_TIMEOUT, runner)
        .await
        .is_err()
    {
        tracing::warn!("the job runner did not stop in time; its job is reclaimed later");
    }
    match served {
        // A drain ended by its deadline or a second signal is still the stop
        // this process was asked for.
        Err(kynos::Error::Server(e)) if e.is_requested_shutdown() => {
            info!(reason = %e, "stopped");
            Ok(())
        }
        outcome => Ok(outcome?),
    }
}

/// A new link key for this server, as the administrator is told about it. The
/// secret is shown this once and kept nowhere.
fn new_link_key() -> Result<String, KeyError> {
    let (key, secret) = SecretKey::generate()?;
    Ok(format!(
        "Secret, for WW_LINK_KEY on this server. Keep it like a password:\n\n  {}\n\n\
         Fingerprint, for the administrator of the Beam server:\n\n  {}\n",
        secret.expose(),
        key.fingerprint(),
    ))
}

/// With a client key, show its public half and refuse a provider that cannot
/// do the strict sign-in. A provider that does not answer stops nothing: it
/// may start after Stacks, and every sign-in checks again.
async fn check_sign_in(oidc: &OidcProvider) -> Result<()> {
    let Some(jwk) = oidc.public_jwk() else {
        return Ok(());
    };
    info!("signing in with a client key; register its public half, the next line, at the provider");
    // On a line of its own rather than in the log event, whose JSON would
    // escape the quotes: this line is copied into the provider as it is.
    println!("{jwk}");
    match oidc.check_support().await {
        Err(e @ AuthError::UnsupportedProvider(_)) => Err(eyre!("{e}")),
        Err(e) => {
            tracing::warn!(reason = %e, "could not check the identity provider; sign-ins will");
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

/// The `tracing` filter for the configured `log_level`, an `EnvFilter`
/// directive string; one that does not parse falls back to `info`.
fn log_filter(level: &str) -> EnvFilter {
    EnvFilter::try_new(level).unwrap_or_else(|_| EnvFilter::new("info"))
}

/// Install the Prometheus recorder, then run `build`.
///
/// Whatever `build` makes may publish metrics as it is built (the metadata
/// provider's breakers set their circuit gauge), and a metric written before
/// the recorder exists goes to the no-op recorder and is lost.
fn with_metrics<T>(build: impl FnOnce() -> Result<T>) -> Result<(PrometheusHandle, T)> {
    let prometheus = PrometheusBuilder::new()
        .install_recorder()
        .map_err(|e| eyre!("failed to install the Prometheus recorder: {e}"))?;
    Ok((prometheus, build()?))
}

/// How long shutdown waits for the job runner to release its jobs.
const RUNNER_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Cancel `token` on the first `SIGINT` or `SIGTERM` (Ctrl-C elsewhere): the
/// signals the server's own graceful shutdown listens for.
///
/// A listener that cannot be installed never fires; the runner then stops
/// when `serve` returns.
async fn cancel_on_signal(token: CancellationToken) {
    use std::future::pending;

    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %e, "cannot listen for Ctrl-C");
            pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                if term.recv().await.is_none() {
                    pending::<()>().await;
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "cannot listen for SIGTERM");
                pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    token.cancel();
}

#[cfg(test)]
mod tests {
    use super::{check_sign_in, log_filter, new_link_key, with_metrics};
    use stacks_core::auth::oidc::{OidcHttp, OidcProvider};
    use stacks_core::config::models::{ClientCredential, OidcConfig};
    use stacks_core::media::{CameoProvider, ProviderSettings};

    /// The only test in this binary that installs a recorder.
    #[tokio::test]
    async fn the_circuit_gauge_is_exported_from_start_up() {
        let (prometheus, _metadata) = with_metrics(|| {
            Ok(CameoProvider::new(
                "test-key",
                &ProviderSettings::default(),
            )?)
        })
        .expect("the recorder installs and the provider builds");
        let scraped = prometheus.render();
        for provider in ["tmdb", "anilist"] {
            let series = format!("stacks_metadata_circuit_state{{provider=\"{provider}\"}} 0");
            assert!(scraped.lines().any(|l| l == series), "{scraped}");
        }
    }

    /// A client of `issuer` with an Ed25519 key (32 zero bytes).
    fn keyed(issuer: &str) -> OidcProvider {
        let key = format!("MC4CAQAwBQYDK2VwBCIEI{}", "A".repeat(43));
        let config = OidcConfig {
            issuer: issuer.to_owned(),
            client_id: "stacks".to_owned(),
            credential: ClientCredential::Key(format!(
                "-----BEGIN PRIVATE KEY-----\n{key}\n-----END PRIVATE KEY-----"
            )),
            redirect_uri: "http://localhost:3000/auth/callback".to_owned(),
            internal_issuer: None,
        };
        let http = OidcHttp::new(std::time::Duration::from_secs(5)).expect("an HTTP client");
        OidcProvider::new(config, http).expect("a usable key")
    }

    #[tokio::test]
    async fn a_client_key_the_provider_cannot_use_stops_the_start() {
        let idp = wiremock::MockServer::start().await;
        let issuer = idp.uri();
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "issuer": issuer,
                    "authorization_endpoint": format!("{issuer}/auth"),
                    "token_endpoint": format!("{issuer}/token"),
                    "jwks_uri": format!("{issuer}/keys"),
                    "response_types_supported": ["code"],
                    "subject_types_supported": ["public"],
                    "id_token_signing_alg_values_supported": ["ES256"],
                    "token_endpoint_auth_signing_alg_values_supported": ["ES256"],
                })),
            )
            .mount(&idp)
            .await;
        let refused = check_sign_in(&keyed(&issuer)).await.unwrap_err();
        assert!(refused.to_string().contains("EdDSA"), "{refused}");
    }

    #[tokio::test]
    async fn a_provider_that_is_down_does_not_stop_the_start() {
        check_sign_in(&keyed("http://127.0.0.1:9"))
            .await
            .expect("Stacks starts");
    }

    #[test]
    fn a_generated_link_key_loads_and_has_the_printed_fingerprint() {
        let printed = new_link_key().expect("a key");
        let word = |prefix: &str| {
            printed
                .split_whitespace()
                .find(|word| word.starts_with(prefix))
                .expect("printed")
        };
        let key = stacks_link::SecretKey::from_encoded(word("stacks-link-sk1_")).expect("a secret");
        assert_eq!(key.fingerprint().to_string(), word("sha256:"));
    }

    #[test]
    fn the_configured_log_level_sets_the_filter() {
        assert_eq!(log_filter("debug").to_string(), "debug");
        assert_eq!(
            log_filter("info,stacks_core::jobs=debug").to_string(),
            "stacks_core::jobs=debug,info"
        );
    }

    #[test]
    fn an_unparseable_log_level_falls_back_to_info() {
        assert_eq!(log_filter("stacks_core=loud").to_string(), "info");
    }
}
