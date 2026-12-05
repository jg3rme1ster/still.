//! UI-independent application service. Network/index work owns a background
//! thread and runtime; the native UI observes snapshots through a revision.
use crate::{
    model::*,
    playlist_io, secret,
    store::{ChannelIndex, IndexChange, Store},
    youtube::YouTube,
    yt_dlp::YtDlp,
};
use anyhow::{Context, Result, anyhow, bail};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

#[derive(Clone)]
pub struct AppState {
    store: Arc<Mutex<Store>>,
    pub directory: PathBuf,
    progress: Arc<Mutex<IndexProgress>>,
    indexing: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    revision: Arc<AtomicU64>,
}

impl AppState {
    pub fn new(directory: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&directory)
            .context("Der Datenordner konnte nicht angelegt werden.")?;
        let store = Store::open(&directory.join("library.sqlite"))?;
        Ok(Self {
            store: Arc::new(Mutex::new(store)),
            directory,
            progress: Arc::new(Mutex::new(IndexProgress::default())),
            indexing: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
            revision: Arc::new(AtomicU64::new(1)),
        })
    }

    pub fn db(&self) -> Result<MutexGuard<'_, Store>> {
        self.store.lock().map_err(|_| {
            anyhow!("Die Bibliothek ist vorübergehend nicht verfügbar. Bitte starte die App neu.")
        })
    }

    pub fn library(&self) -> Result<Library> {
        self.db()?
            .library(secret::configured(&self.directory), &self.directory)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    fn publish(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
    }

    pub fn mutate(&self, action: Mutation) -> Result<Library> {
        let mut store = self.db()?;
        // Checked under the same database lock used to reserve an index run:
        // deleting a channel cannot race with its captured indexing snapshot.
        if self.indexing.load(Ordering::Acquire)
            && matches!(
                &action,
                Mutation::RemoveChannel { .. } | Mutation::AddChannel { .. }
            )
        {
            bail!("Warte, bis die Indexierung beendet ist, oder brich sie zuerst ab.");
        }
        store.apply(action)?;
        let library = store.library(secret::configured(&self.directory), &self.directory)?;
        drop(store);
        self.publish();
        Ok(library)
    }

    pub fn refresh_link(&self, id: &str, stop: &AtomicBool) -> Result<()> {
        if self.db()?.pending_links(Some(id))?.is_empty() {
            return Ok(());
        }
        let video = YtDlp::new()?.single(id, stop)?;
        let mut store = self.db()?;
        // A concurrent channel index may already have refreshed this title.
        if !store.pending_links(Some(id))?.is_empty() {
            store.update_link_metadata(&video)?;
            self.publish();
        }
        Ok(())
    }

    pub fn save_position(&self, video_id: &str, seconds: f64) -> Result<()> {
        let video_id = crate::input::video_id(video_id)?;
        self.db()?
            .apply(Mutation::SavePosition { video_id, seconds })?;
        self.publish();
        Ok(())
    }

    pub fn save_settings(&self, settings: Settings) -> Result<()> {
        self.db()?.save_settings(&settings)?;
        self.publish();
        Ok(())
    }

    pub fn save_api_key(&self, key: &str) -> Result<()> {
        // Serialize key file replacement with other service writes.
        let _store = self.db()?;
        secret::save(&self.directory, key)?;
        self.publish();
        Ok(())
    }

    pub fn clear_api_key(&self) -> Result<()> {
        let _store = self.db()?;
        secret::clear(&self.directory)?;
        self.publish();
        Ok(())
    }

    pub fn export_playlists(&self, path: &Path, playlist_id: Option<&str>) -> Result<usize> {
        let file = playlist_io::from_library(&self.library()?, playlist_id)?;
        playlist_io::write(path, &file)
    }

    pub fn import_playlists(&self, path: &Path) -> Result<Library> {
        let file = playlist_io::read(path)?;
        let mut store = self.db()?;
        store.import_playlists(&file)?;
        let library = store.library(secret::configured(&self.directory), &self.directory)?;
        drop(store);
        self.publish();
        Ok(library)
    }

    pub fn progress(&self) -> IndexProgress {
        self.progress.lock().map(|p| p.clone()).unwrap_or_default()
    }

    pub fn cancel_index(&self) {
        self.cancel.store(true, Ordering::Release);
        self.publish();
    }

    pub fn start_index(&self, channel_id: Option<String>, full: bool) -> Result<()> {
        let store = self.db()?;
        if self.indexing.load(Ordering::Acquire) {
            bail!("Eine Indexierung läuft bereits.");
        }
        let settings = store.settings()?;
        let backend = if settings.index_backend == "api" {
            let key = secret::load(&self.directory)?.ok_or_else(|| anyhow!("Für den gewählten API-Modus einen Schlüssel eintragen oder unter Einstellungen yt-dlp wählen."))?;
            IndexBackend::Api(YouTube::new(key)?)
        } else {
            IndexBackend::YtDlp(YtDlp::new()?)
        };
        let channels: Vec<_> = store
            .channels()?
            .into_iter()
            .filter(|c| {
                channel_id
                    .as_ref()
                    .map(|id| id == &c.id)
                    .unwrap_or(c.enabled)
            })
            .collect();
        if channels.is_empty() {
            bail!("Es sind keine passenden aktiven Kanäle vorhanden.");
        }
        let mut progress = self
            .progress
            .lock()
            .map_err(|_| anyhow!("Die Indexierung konnte nicht gestartet werden."))?;
        self.indexing.store(true, Ordering::Release);
        self.cancel.store(false, Ordering::Release);
        *progress = IndexProgress {
            running: true,
            total_channels: channels.len(),
            message: if matches!(&backend, IndexBackend::YtDlp(_)) {
                "Kanäle werden mit yt-dlp abgeglichen …"
            } else {
                "Kanäle werden mit der YouTube-API abgeglichen …"
            }
            .into(),
            ..Default::default()
        };
        drop(progress);
        drop(store);
        self.publish();
        let state = self.clone();
        let launched = std::thread::Builder::new()
            .name("still-channel-index".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
                        let runtime = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .context("Die Indexierung konnte nicht gestartet werden.")?;
                        runtime.block_on(index_channels(
                            &state,
                            &backend,
                            channels,
                            if full { 0 } else { settings.max_videos },
                            settings.include_live,
                        ))
                    }))
                    .unwrap_or_else(|_| Err(anyhow!("Die Indexierung wurde unerwartet beendet.")));
                state.finish_index(result);
            });
        if let Err(error) = launched {
            self.finish_index(Err(anyhow!(
                "Die Indexierung konnte nicht gestartet werden."
            )));
            return Err(error).context("Die Indexierung konnte nicht gestartet werden.");
        }
        Ok(())
    }

    fn record_index(&self, checked: usize, added: usize, changed: bool) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.checked_videos += checked;
            progress.saved_videos += added;
        }
        if changed {
            self.publish();
        }
    }

    fn finish_index(&self, result: Result<()>) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.running = false;
            progress.cancelled = self.cancel.load(Ordering::Acquire);
            if let Err(error) = result {
                progress.errors.push(error.to_string());
            }
            progress.message = if progress.cancelled {
                "Abgebrochen. Bereits gespeicherte Videos bleiben erhalten."
            } else if !progress.errors.is_empty() {
                "Abgleich beendet. Einige Kanäle konnten nicht aktualisiert werden."
            } else {
                "Deine Bibliothek ist aktualisiert."
            }
            .into();
        }
        self.indexing.store(false, Ordering::Release);
        self.publish();
    }
}

enum IndexBackend {
    YtDlp(YtDlp),
    Api(YouTube),
}

async fn index_channels(
    state: &AppState,
    backend: &IndexBackend,
    channels: Vec<Channel>,
    limit: u32,
    include_live: bool,
) -> Result<()> {
    for channel in channels {
        if state.cancel.load(Ordering::Acquire) {
            break;
        }
        {
            let mut progress = state
                .progress
                .lock()
                .map_err(|_| anyhow!("Indexstatus nicht verfügbar."))?;
            progress.channel = channel.name.clone();
            progress.message = format!("{} wird indexiert …", channel.name);
        }
        state.publish();
        let result = match backend {
            IndexBackend::Api(api) => {
                index_channel(state, api, &channel, limit, include_live).await
            }
            // Already running on a dedicated worker, so the child-process
            // reader need not occupy a second blocking/runtime thread.
            IndexBackend::YtDlp(helper) => {
                index_channel_ytdlp(state, helper, &channel, limit, include_live)
            }
        };
        if state.cancel.load(Ordering::Acquire) {
            break;
        }
        state.db()?.indexed(
            &channel.id,
            result.as_ref().err().map(|e| e.to_string()).as_deref(),
        )?;
        {
            let mut progress = state
                .progress
                .lock()
                .map_err(|_| anyhow!("Indexstatus nicht verfügbar."))?;
            progress.finished_channels += 1;
            if let Err(error) = result {
                progress.errors.push(format!("{}: {error}", channel.name));
            }
        }
        state.publish();
    }
    Ok(())
}

fn index_channel_ytdlp(
    state: &AppState,
    helper: &YtDlp,
    channel: &Channel,
    limit: u32,
    include_live: bool,
) -> Result<()> {
    let url = channel
        .yt_id
        .as_deref()
        .filter(|id| crate::input::channel_id(id))
        .map(|id| format!("https://www.youtube.com/channel/{id}"))
        .unwrap_or_else(|| channel.url.clone());
    let known = state.db()?.channel_index(&channel.id)?;
    let mut missing_live: HashSet<_> = known.broadcasts().cloned().collect();
    let mut resolved = false;
    helper.index(&url, limit, include_live, &state.cancel, |entry| {
        if !resolved {
            state.db()?.resolved_channel(
                &channel.id,
                &entry.channel_id,
                None,
                &entry.channel_title,
            )?;
            resolved = true;
        }
        missing_live.remove(&entry.video.id);
        let change = known.classify(&entry.video.id, entry.video.live_status != "none");
        match change {
            IndexChange::New | IndexChange::Refresh => {
                state.db()?.save_metadata(&channel.id, &[entry.video])?
            }
            IndexChange::LinkHidden => state
                .db()?
                .link_hidden_source(&channel.id, &entry.video.id)?,
            IndexChange::Skip => {}
        }
        state.record_index(
            1,
            usize::from(change == IndexChange::New),
            change != IndexChange::Skip,
        );
        Ok(())
    })?;
    // A broadcast can end or move beyond the current tab limit. Absence from a
    // partial listing is not evidence that it ended. Ask for its current status.
    if include_live {
        for id in missing_live {
            if state.cancel.load(Ordering::Acquire) {
                break;
            }
            match helper.lookup_single(&id, &state.cancel) {
                Ok(Some(video)) => state.db()?.save_metadata(&channel.id, &[video])?,
                Ok(None) => state.db()?.remove_metadata(&id)?,
                Err(_) if state.cancel.load(Ordering::Acquire) => break,
                Err(error) => {
                    // A transient failure must not discard a station or prevent
                    // the remaining broadcasts from being checked.
                    if let Ok(mut progress) = state.progress.lock() {
                        progress
                            .errors
                            .push(format!("{} · Livestatus {id}: {error}", channel.name));
                    }
                    continue;
                }
            }
            state.record_index(1, 0, true);
        }
    }
    Ok(())
}

async fn api_index_batch(
    state: &AppState,
    api: &YouTube,
    channel_id: &str,
    known: &ChannelIndex,
    seen: &mut HashSet<String>,
    listed: &[String],
    broadcasts: bool,
) -> Result<()> {
    let mut ids = Vec::new();
    for id in listed.iter().filter(|id| seen.insert((*id).clone())) {
        match known.classify(id, broadcasts) {
            IndexChange::New | IndexChange::Refresh => ids.push(id.clone()),
            IndexChange::LinkHidden => state.db()?.link_hidden_source(channel_id, id)?,
            IndexChange::Skip => {}
        }
    }
    let metadata = api.videos(&ids).await?;
    if state.cancel.load(Ordering::Acquire) {
        return Ok(());
    }
    if !ids.is_empty() {
        let mut db = state.db()?;
        if broadcasts {
            for id in &ids {
                if !metadata.iter().any(|video| &video.id == id) {
                    db.remove_metadata(id)?;
                }
            }
        }
        db.save_metadata(channel_id, &metadata)?;
    }
    let added = metadata
        .iter()
        .filter(|v| known.classify(&v.id, broadcasts) == IndexChange::New)
        .count();
    state.record_index(listed.len(), added, !ids.is_empty());
    Ok(())
}

async fn index_channel(
    state: &AppState,
    api: &YouTube,
    channel: &Channel,
    limit: u32,
    include_live: bool,
) -> Result<()> {
    let resolved = api.resolve(&channel.url, channel.yt_id.as_deref()).await?;
    if state.cancel.load(Ordering::Acquire) {
        return Ok(());
    }
    state.db()?.resolved_channel(
        &channel.id,
        &resolved.id,
        Some(&resolved.uploads),
        &resolved.title,
    )?;
    let known = state.db()?.channel_index(&channel.id)?;
    let mut seen = HashSet::new();
    if include_live {
        // Broadcasts can be absent from uploads. Refresh known identities and
        // discover current broadcasts separately, preserving the existing flow.
        let mut live_ids: Vec<_> = known.broadcasts().cloned().collect();
        match api.live_videos(&resolved.id).await {
            Ok(ids) => live_ids.extend(ids),
            Err(error) => {
                if let Ok(mut progress) = state.progress.lock() {
                    progress
                        .errors
                        .push(format!("{} · Livestreamsuche: {error}", channel.name));
                }
            }
        }
        live_ids.sort();
        live_ids.dedup();
        for batch in live_ids.chunks(50) {
            if state.cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            api_index_batch(state, api, &channel.id, &known, &mut seen, batch, true).await?;
        }
    }
    let mut token = None;
    let mut checked = 0usize;
    let mut tokens = HashSet::new();
    loop {
        if state.cancel.load(Ordering::Acquire) {
            break;
        }
        let page = api.uploads(&resolved.uploads, token.as_deref()).await?;
        let remaining = if limit == 0 {
            usize::MAX
        } else {
            (limit as usize).saturating_sub(checked)
        };
        let ids: Vec<_> = page.ids.into_iter().take(remaining).collect();
        if state.cancel.load(Ordering::Acquire) {
            break;
        }
        api_index_batch(state, api, &channel.id, &known, &mut seen, &ids, false).await?;
        checked += ids.len();
        if limit != 0 && checked >= limit as usize {
            break;
        }
        token = page.next;
        if token.is_none() {
            break;
        }
        if !tokens.insert(token.clone()) {
            bail!("YouTube hat einen wiederholten Seitenzeiger geliefert.");
        }
    }
    Ok(())
}

pub fn open_youtube(video_id: &str) -> Result<()> {
    let id = crate::input::video_id(video_id)?;
    open_url(&format!("https://www.youtube.com/watch?v={id}"))
}

pub fn open_youtube_channel(value: &str) -> Result<()> {
    open_url(&crate::input::channel_url(value)?)
}

fn open_url(url: &str) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(0x08000000)
            .spawn()
            .context("Der Browser konnte nicht geöffnet werden.")?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        bail!("Diese Ausgabe unterstützt Windows.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_service_shares_mutations_and_revisions_between_clones() {
        let directory = tempfile::tempdir().unwrap();
        let state = AppState::new(directory.path().into()).unwrap();
        let clone = state.clone();
        let revision = state.revision();
        state
            .mutate(Mutation::SavePlaylist {
                id: None,
                name: "Mein Mix".into(),
                kind: "manual".into(),
                category_id: None,
            })
            .unwrap();
        assert_eq!(clone.library().unwrap().playlists.len(), 1);
        assert!(clone.revision() > revision);
        assert!(!clone.library().unwrap().settings.video_visible);
    }

    #[test]
    fn repeat_index_skips_known_ids_and_keeps_reading_later_pages() {
        use serde_json::json;
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(dir.path().into()).unwrap();
        let channel = state
            .db()
            .unwrap()
            .channels()
            .unwrap()
            .into_iter()
            .find(|c| c.id == "seed-3")
            .unwrap();
        let cached = Metadata {
            id: "zXGb3k-A1Vo".into(),
            title: "Known".into(),
            duration: 123,
            live_status: "none".into(),
            embeddable: true,
            upload: ChannelUpload {
                position: Some(1),
                ..Default::default()
            },
        };
        let hidden = "xHiee5gcwZ0";
        let new_id = "3uCqB75sO6M";
        state
            .db()
            .unwrap()
            .save_metadata(&channel.id, &[cached.clone()])
            .unwrap();
        state
            .db()
            .unwrap()
            .apply(Mutation::RemoveVideo {
                video_id: hidden.into(),
            })
            .unwrap();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = YouTube::fixture(server.local_addr().unwrap());
        // A nonblocking accept lets a failing assertion terminate the fixture too.
        server.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let known_id = cached.id.clone();
        let handle = std::thread::spawn(move || {
            let mut details = Vec::new();
            while !done.load(Ordering::Acquire) {
                let (mut socket, _) = match server.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        continue;
                    }
                    Err(e) => panic!("{e}"),
                };
                // Windows inherits the listener's nonblocking mode. Reading
                // headers must wait for the client after accept succeeds.
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut header = String::new();
                loop {
                    header.clear();
                    if reader.read_line(&mut header).unwrap() == 0 || header.trim().is_empty() {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap();
                let url = url::Url::parse(&format!("http://localhost{path}")).unwrap();
                let data = match url.path() {
                    "/channels" => json!({"items":[{"id":"UC0123456789012345678901","snippet":{"title":"Test"},"contentDetails":{"relatedPlaylists":{"uploads":"uploads"}}}]}),
                    "/playlistItems" if url.query_pairs().any(|(k,_)| k=="pageToken") =>
                        json!({"items":[{"contentDetails":{"videoId":hidden}},{"contentDetails":{"videoId":new_id}}]}),
                    "/playlistItems" => json!({"items":[{"contentDetails":{"videoId":known_id}}],"nextPageToken":"next"}),
                    "/videos" => {
                        details.push(url.query_pairs().find(|(k,_)| k=="id").unwrap().1.into_owned());
                        json!({"items":[{"id":new_id,"snippet":{"title":"Neu","publishedAt":"2026-10-01T00:00:00Z"},"status":{"embeddable":true}}]})
                    }
                    _ => panic!("Unerwarteter Aufruf {path}"),
                }.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{data}", data.len()).unwrap();
            }
            details
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let first = rt.block_on(index_channel(&state, &api, &channel, 0, false));
        let second = rt.block_on(index_channel(&state, &api, &channel, 0, false));
        stop.store(true, Ordering::Release);
        let requests = handle.join().unwrap();
        first.unwrap();
        second.unwrap();
        assert_eq!(requests, [new_id]);
        assert_eq!(state.progress().saved_videos, 1);
        assert_eq!(state.progress().checked_videos, 6);
        let library = state.library().unwrap();
        assert!(library.videos.iter().any(|v| v.id == hidden && v.removed));
        assert_eq!(library.videos.iter().filter(|v| !v.removed).count(), 2);
    }

    #[test]
    fn channel_mutations_cannot_cross_a_reserved_index_run() {
        let directory = tempfile::tempdir().unwrap();
        let state = AppState::new(directory.path().into()).unwrap();
        state.indexing.store(true, Ordering::Release);
        assert!(
            state
                .mutate(Mutation::RemoveChannel {
                    id: "seed-3".into()
                })
                .is_err()
        );
        assert!(
            state
                .mutate(Mutation::AddChannel {
                    url: "@NewChannel".into(),
                    category_id: None
                })
                .is_err()
        );
        state.cancel_index();
        assert!(state.cancel.load(Ordering::Acquire));
        state.finish_index(Ok(()));
        assert!(state.progress().cancelled && !state.progress().running);
        state
            .mutate(Mutation::RemoveChannel {
                id: "seed-3".into(),
            })
            .unwrap();
        assert_eq!(state.library().unwrap().channels.len(), 21);
    }
}
