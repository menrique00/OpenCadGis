//! HTTP transport for map providers (`ocs_geo::providers` is network-free).
//!
//! Native: a blocking `ureq` request on its own thread, through the shared
//! agent (`network::agent`: system certificate store and proxy). Web: the
//! browser `fetch` with the same caps the remote-raster loader uses.
//! Either way the result comes back as an iced `Task` message, so the UI
//! never waits on the network.

/// Largest body accepted (a service description or one tile).
#[cfg(not(target_arch = "wasm32"))]
const MAX_BYTES: u64 = 8 * 1024 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Fetches `url`; the error is a human-readable reason.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn fetch(url: String) -> Result<Vec<u8>, String> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_blocking(&url));
    });
    rx.await
        .unwrap_or_else(|_| Err("the download thread stopped".to_string()))
}

/// Fetches `url` and runs `then` on the bytes **on the same worker thread**
/// (native), so decoding and meshing a tile never runs on the UI thread.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn fetch_then<T: Send + 'static>(
    url: String,
    then: impl FnOnce(Vec<u8>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_blocking(&url).and_then(then));
    });
    rx.await
        .unwrap_or_else(|_| Err("the download thread stopped".to_string()))
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_blocking(url: &str) -> Result<Vec<u8>, String> {
    fetch_blocking_with_cache_control(url).map(|(body, _)| body)
}

/// Blocking GET returning the body and the response's `Cache-Control`
/// header (the tile cache's lifetime source). Native only; call it from a
/// worker thread ([`run_job`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn fetch_blocking_with_cache_control(url: &str) -> Result<(Vec<u8>, Option<String>), String> {
    let agent = crate::network::agent(TIMEOUT);
    let mut resp = agent
        .get(url)
        .header("User-Agent", concat!("OpenCADStudio/", env!("OCS_APP_VERSION")))
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => format!("HTTP {code}"),
            ureq::Error::Timeout(_) => "the request timed out".to_string(),
            other => other.to_string(),
        })?;
    let cache_control = resp
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = resp
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    Ok((body, cache_control))
}

/// Runs `job` on its own thread and awaits its result (native), so disk
/// and network work never block the UI thread.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn run_job<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    rx.await.ok()
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn fetch(url: String) -> Result<Vec<u8>, String> {
    use crate::scene::model::image_model::RemoteFetchError as E;
    crate::scene::model::image_model::fetch_url_bytes(&url)
        .await
        .map_err(|e| match e {
            E::Network => "the network request failed (offline, DNS or CORS)".to_string(),
            E::Status(code) => format!("HTTP {code}"),
            E::TooLarge => "the response is too large".to_string(),
            E::Timeout => "the request timed out".to_string(),
        })
}

/// Web: the browser has one thread; `then` runs after the fetch settles.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn fetch_then<T: 'static>(
    url: String,
    then: impl FnOnce(Vec<u8>) -> Result<T, String> + 'static,
) -> Result<T, String> {
    fetch(url).await.and_then(then)
}
