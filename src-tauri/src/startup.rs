use crate::{channel, downloader, http_cache};
use serde::Serialize;

#[derive(Clone, Serialize)]
pub struct Startup {
    pub cs2: Option<downloader::LauncherGitMetadata>,
    pub csgo: downloader::LauncherGitMetadata,
    pub channel: channel::Document,
    pub cannot_update: bool,
}
static STARTUP: tokio::sync::Mutex<Option<Startup>> = tokio::sync::Mutex::const_new(None);

pub async fn load() -> Startup {
    let mut cached = STARTUP.lock().await;
    if let Some(result) = cached.as_ref().filter(|result| !result.cannot_update) {
        return result.clone();
    }
    if cached.is_some() {
        channel::reset_session().await;
        http_cache::reset_session().await;
    }
    let result = async {
        let status = channel::load().await;
        let source_error = if let Some(sources) = &status.document.sources { downloader::seed_public_sources(sources).await.is_err() } else { false };
        let cs2_request = status.document.games.cs2.download_url.is_empty()
            .then(|| tokio::spawn(downloader::load_cs2_git_metadata()));
        let csgo = downloader::load_git_metadata().await.unwrap_or(downloader::LauncherGitMetadata { releases: vec![], nightlies: vec![] });
        let cs2 = match cs2_request {
            Some(request) => request.await.ok().and_then(Result::ok),
            None => None,
        };
        let missing_cs2 = status.document.games.cs2.download_url.is_empty() && cs2.as_ref().is_none_or(|metadata| metadata.releases.is_empty());
        Startup { cs2, csgo, channel: status.document, cannot_update: source_error || status.warning.is_some() || http_cache::used_stale_data() || missing_cs2 }
    }.await;
    *cached = Some(result.clone());
    result
}
