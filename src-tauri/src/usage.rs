//! Sends the anonymous daily count: on startup and every 6 hours it asks the
//! core for today's report (`None` without consent or once sent today) and
//! posts it. A failed send is logged and dropped.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use waft_core::{Core, UsageReport};

const URL: &str = "https://api.usewaft.app/ping";
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// The `/ping` body: the core's report plus what only the shell knows.
#[derive(Serialize)]
struct Ping<'a> {
    platform: &'static str,
    version: &'static str,
    #[serde(flatten)]
    report: &'a UsageReport,
}

pub fn spawn(core: Arc<Core>) {
    tauri::async_runtime::spawn(async move {
        let client = match client() {
            Ok(client) => client,
            Err(err) => return log::warn!("usage count: no HTTP client: {err}"),
        };
        loop {
            if let Some(report) = core.take_usage_report() {
                send(&client, &report).await;
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// Built on webpki roots and ring, as iroh's relay client is, so Android
/// needs no platform verifier set up.
fn client() -> Result<reqwest::Client, Box<dyn std::error::Error>> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .timeout(Duration::from_secs(30))
        .build()?)
}

async fn send(client: &reqwest::Client, report: &UsageReport) {
    let ping = Ping {
        platform: std::env::consts::OS,
        version: env!("CARGO_PKG_VERSION"),
        report,
    };
    match client.post(URL).json(&ping).send().await {
        Ok(response) if response.status().is_success() => {}
        Ok(response) => log::warn!("usage count: refused with {}", response.status()),
        Err(err) => log::warn!("usage count: not sent: {err}"),
    }
}
