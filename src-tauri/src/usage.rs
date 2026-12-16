//! Sends the anonymous daily count: on startup and every 15 minutes it asks
//! the core for today's report (`None` without consent or once taken today)
//! and posts it. Only this loop may take the report: a UI call would use up the
//! day's count. A failed send is kept and retried on the next tick while
//! consent holds; one the API refuses for good (a 4xx but 429) is dropped.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use waft_core::{Core, UsageReport};

const URL: &str = "https://api.usewaft.app/ping";
// Short, because sleep doesn't advance while the device sleeps; `take` caps
// reports at one per UTC day.
const EVERY: Duration = Duration::from_secs(15 * 60);

/// The `/ping` body: the core's report plus what only the shell knows.
#[derive(Serialize)]
struct Ping<'a> {
    platform: &'static str,
    version: &'static str,
    #[serde(flatten)]
    report: &'a UsageReport,
}

pub fn spawn(core: Arc<Core>) {
    if crate::WAFT_DEV {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let client = match client() {
            Ok(client) => client,
            Err(err) => return log::warn!("usage count: no HTTP client: {err}"),
        };
        let mut pending: Option<UsageReport> = None;
        loop {
            if core.settings().usage_counts != Some(true) {
                pending = None;
            }
            if pending.is_none() {
                pending = core.take_usage_report();
            }
            if let Some(report) = &pending
                && send(&client, report).await
            {
                pending = None;
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// Built on webpki roots and ring, as iroh's relay client is, so Android
/// needs no platform verifier set up.
pub(crate) fn client() -> Result<reqwest::Client, Box<dyn std::error::Error>> {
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

/// Whether the report is done with: the API took it or refused it for good.
async fn send(client: &reqwest::Client, report: &UsageReport) -> bool {
    let ping = Ping {
        platform: std::env::consts::OS,
        version: env!("CARGO_PKG_VERSION"),
        report,
    };
    match client.post(URL).json(&ping).send().await {
        Ok(response) if response.status().is_success() => true,
        Ok(response) => {
            log::warn!("usage count: refused with {}", response.status());
            refused_for_good(response.status())
        }
        Err(err) => {
            log::warn!("usage count: not sent: {err}");
            false
        }
    }
}

/// A 4xx other than 429 won't change on retry; keeping it would block every
/// later day's count.
fn refused_for_good(status: reqwest::StatusCode) -> bool {
    status.is_client_error() && status != reqwest::StatusCode::TOO_MANY_REQUESTS
}

#[cfg(test)]
mod tests {
    use super::refused_for_good;
    use reqwest::StatusCode;

    #[test]
    fn drops_a_refused_count_but_retries_rate_limits_and_server_errors() {
        assert!(refused_for_good(StatusCode::BAD_REQUEST));
        assert!(refused_for_good(StatusCode::NOT_FOUND));
        assert!(!refused_for_good(StatusCode::TOO_MANY_REQUESTS));
        assert!(!refused_for_good(StatusCode::INTERNAL_SERVER_ERROR));
        assert!(!refused_for_good(StatusCode::SERVICE_UNAVAILABLE));
    }
}
