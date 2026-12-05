//! Ordered persistence and file-dialog work, independent of the GPUI runtime.
use crate::{
    app::AppState,
    model::{Library, LibraryNavigation, Mutation, Settings},
};
use anyhow::Result;
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

pub(super) enum Work {
    Refresh,
    Mutate(Mutation),
    SaveLink(String),
    Settings(Settings),
    Navigation(LibraryNavigation),
    Position(String, f64),
    SaveKey(String),
    ClearKey,
    Import,
    Export(Option<String>),
    NewPlaylist(String, String, Option<String>, Option<String>),
    RenamePlaylist(String, String),
    Restore(String),
    ChannelEnabled(String),
    FlushQuit(Option<(String, f64)>),
}
pub(super) enum WorkResult {
    Library(Library),
    Refreshed(Library),
    Notice(String),
    Error(String),
    Done,
    Flushed(std::result::Result<(), String>),
}

// One ordered worker prevents a slow read from replacing newer UI mutations.
pub(super) fn worker(state: AppState) -> (mpsc::Sender<Work>, mpsc::Receiver<WorkResult>) {
    let (tx, rx) = mpsc::channel();
    let (out, incoming) = mpsc::channel();
    let (links, pending) = mpsc::channel::<String>();
    let stop = Arc::new(AtomicBool::new(false));
    let link_state = state.clone();
    let link_stop = stop.clone();
    let notices = out.clone();
    std::thread::spawn(move || {
        let initial = link_state
            .db()
            .and_then(|db| db.pending_links(None))
            .unwrap_or_default();
        for (id, manual) in initial
            .into_iter()
            .map(|id| (id, false))
            .chain(pending.into_iter().map(|id| (id, true)))
        {
            if link_stop.load(Ordering::Acquire) {
                break;
            }
            if link_state.refresh_link(&id, &link_stop).is_err() && manual {
                let _ = notices.send(WorkResult::Notice(
                    "Link gespeichert. Videodaten derzeit nicht abrufbar.".into(),
                ));
            }
        }
    });
    std::thread::spawn(move || {
        while let Ok(work) = rx.recv() {
            let result: Result<WorkResult> = (|| match work {
                Work::Refresh => Ok(WorkResult::Refreshed(state.library()?)),
                Work::Mutate(action) => Ok(WorkResult::Library(state.mutate(action)?)),
                Work::SaveLink(value) => {
                    let id = state.db()?.save_link(&value)?;
                    let library = state.library()?;
                    if library
                        .videos
                        .iter()
                        .any(|video| video.id == id && video.blocked)
                    {
                        let _ = out.send(WorkResult::Notice("Link gespeichert. Der Titel ist gesperrt und unter „Entfernte anzeigen“ sichtbar.".into()));
                    }
                    let _ = links.send(id);
                    Ok(WorkResult::Library(library))
                }
                Work::Navigation(navigation) => {
                    state.db()?.save_navigation(&navigation)?;
                    Ok(WorkResult::Done)
                }
                Work::Settings(settings) => {
                    state.save_settings(settings)?;
                    Ok(WorkResult::Done)
                }
                Work::Position(id, seconds) => {
                    state.save_position(&id, seconds)?;
                    Ok(WorkResult::Done)
                }
                Work::FlushQuit(position) => {
                    stop.store(true, Ordering::Release);
                    // FIFO guarantees that older saves finish before the final
                    // position. A file picker may still be open on this worker;
                    // the UI remains responsive until it receives this reply.
                    let saved = position
                        .map(|(id, seconds)| state.save_position(&id, seconds))
                        .transpose()
                        .map(|_| ())
                        .map_err(|error| error.to_string());
                    Ok(WorkResult::Flushed(saved))
                }
                Work::SaveKey(key) => {
                    state.save_api_key(&key)?;
                    Ok(WorkResult::Library(state.library()?))
                }
                Work::ClearKey => {
                    state.clear_api_key()?;
                    Ok(WorkResult::Library(state.library()?))
                }
                Work::Restore(id) => {
                    let mut library = state.mutate(Mutation::RestoreVideo {
                        video_id: id.clone(),
                    })?;
                    if library.videos.iter().any(|v| v.id == id && v.blocked) {
                        library = state.mutate(Mutation::ToggleBlock { video_id: id })?;
                    }
                    Ok(WorkResult::Library(library))
                }
                Work::ChannelEnabled(id) => {
                    let library = state.library()?;
                    let channel = library
                        .channels
                        .iter()
                        .find(|c| c.id == id)
                        .ok_or_else(|| anyhow::anyhow!("Kanal nicht mehr vorhanden."))?;
                    Ok(WorkResult::Library(state.mutate(
                        Mutation::UpdateChannel {
                            id,
                            category_id: channel.category_id.clone(),
                            enabled: !channel.enabled,
                        },
                    )?))
                }
                Work::RenamePlaylist(id, name) => {
                    let library = state.library()?;
                    let playlist = library
                        .playlists
                        .iter()
                        .find(|playlist| playlist.id == id)
                        .ok_or_else(|| anyhow::anyhow!("Playlist nicht mehr vorhanden."))?;
                    // Renaming must preserve legacy rules even though the UI
                    // no longer exposes category or playlist-type controls.
                    Ok(WorkResult::Library(state.mutate(
                        Mutation::SavePlaylist {
                            id: Some(id),
                            name,
                            kind: playlist.kind.clone(),
                            category_id: playlist.category_id.clone(),
                        },
                    )?))
                }
                Work::NewPlaylist(name, kind, category_id, video_id) => {
                    let before = state
                        .library()?
                        .playlists
                        .into_iter()
                        .map(|p| p.id)
                        .collect::<HashSet<_>>();
                    let mut library = state.mutate(Mutation::SavePlaylist {
                        id: None,
                        name,
                        kind,
                        category_id,
                    })?;
                    if let (Some(video_id), Some(playlist)) = (
                        video_id,
                        library
                            .playlists
                            .iter()
                            .find(|p| !before.contains(&p.id) && p.kind == "manual"),
                    ) {
                        library = state.mutate(Mutation::PlaylistItem {
                            playlist_id: playlist.id.clone(),
                            video_id,
                            action: "add".into(),
                        })?;
                    }
                    Ok(WorkResult::Library(library))
                }
                Work::Import => {
                    let file = rfd::FileDialog::new()
                        .set_title("Playlists importieren")
                        .add_filter("Playlists", &["json", "m3u", "m3u8"])
                        .pick_file();
                    match file {
                        Some(path) => Ok(WorkResult::Library(state.import_playlists(&path)?)),
                        None => Ok(WorkResult::Done),
                    }
                }
                Work::Export(id) => {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title("Playlists exportieren")
                        .add_filter("still. Playlists", &["json"])
                        .set_file_name("still-playlists.json");
                    if id.is_some() {
                        dialog = dialog.add_filter("M3U8 Playlist", &["m3u8"]);
                    }
                    if let Some(path) = dialog.save_file() {
                        let count = state.export_playlists(&path, id.as_deref())?;
                        Ok(WorkResult::Notice(format!("{count} Playlists exportiert")))
                    } else {
                        Ok(WorkResult::Done)
                    }
                }
            })();
            let message = result.unwrap_or_else(|error| WorkResult::Error(error.to_string()));
            if out.send(message).is_err() {
                break;
            }
        }
        stop.store(true, Ordering::Release);
    });
    (tx, incoming)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn indexed_state() -> (tempfile::TempDir, AppState) {
        let directory = tempfile::tempdir().unwrap();
        let state = AppState::new(directory.path().to_path_buf()).unwrap();
        let channel_id = state.library().unwrap().channels[0].id.clone();
        state
            .db()
            .unwrap()
            .save_metadata(
                &channel_id,
                &[crate::model::Metadata {
                    id: "zXGb3k-A1Vo".into(),
                    title: "Worker fixture".into(),
                    upload: Default::default(),
                    duration: 600,
                    live_status: "none".into(),
                    embeddable: true,
                }],
            )
            .unwrap();
        (directory, state)
    }

    #[test]
    fn quit_flushes_pending_writes_before_final_position() {
        let (_directory, state) = indexed_state();
        let (work, replies) = worker(state.clone());
        let mut settings = state.library().unwrap().settings;
        settings.volume = 17;
        assert!(work.send(Work::Settings(settings)).is_ok());
        assert!(
            work.send(Work::Mutate(Mutation::SavePlaylist {
                id: None,
                name: "Pending at quit".into(),
                kind: "manual".into(),
                category_id: None,
            }))
            .is_ok()
        );
        assert!(work.send(Work::Position("zXGb3k-A1Vo".into(), 12.)).is_ok());
        assert!(
            work.send(Work::FlushQuit(Some(("zXGb3k-A1Vo".into(), 78.5))))
                .is_ok()
        );
        loop {
            match replies.recv_timeout(Duration::from_secs(5)).unwrap() {
                WorkResult::Flushed(result) => {
                    result.unwrap();
                    break;
                }
                WorkResult::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
        let library = state.library().unwrap();
        assert_eq!(library.settings.volume, 17);
        assert!(
            library
                .playlists
                .iter()
                .any(|playlist| playlist.name == "Pending at quit")
        );
        let position: f64 = state
            .db()
            .unwrap()
            .connection
            .query_row(
                "SELECT position FROM video_prefs WHERE video_id='zXGb3k-A1Vo'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(position, 78.5);
        drop(work);
        assert!(matches!(
            replies.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn linked_video_uses_known_metadata_and_flushes_before_quit() {
        let (_directory, state) = indexed_state();
        let (work, replies) = worker(state.clone());
        assert!(
            work.send(Work::SaveLink("https://youtu.be/zXGb3k-A1Vo".into()))
                .is_ok()
        );
        assert!(work.send(Work::FlushQuit(None)).is_ok());
        match replies.recv_timeout(Duration::from_secs(5)).unwrap() {
            WorkResult::Library(library) => {
                assert!(library.saved_links.contains("zXGb3k-A1Vo"));
                assert_eq!(library.videos[0].title, "Worker fixture");
            }
            _ => panic!("Expected saved video"),
        }
        assert!(matches!(
            replies.recv_timeout(Duration::from_secs(5)),
            Ok(WorkResult::Flushed(Ok(())))
        ));
        drop(work);
        assert!(matches!(
            replies.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn smart_playlist_from_title_does_not_attempt_manual_insertion() {
        let (_directory, state) = indexed_state();
        let (work, replies) = worker(state);
        assert!(
            work.send(Work::NewPlaylist(
                "Smart from title".into(),
                "smart".into(),
                None,
                Some("zXGb3k-A1Vo".into()),
            ))
            .is_ok()
        );
        match replies.recv_timeout(Duration::from_secs(5)).unwrap() {
            WorkResult::Library(library) => {
                let playlists: Vec<_> = library
                    .playlists
                    .iter()
                    .filter(|playlist| playlist.name == "Smart from title")
                    .collect();
                assert_eq!(playlists.len(), 1);
                assert_eq!(playlists[0].kind, "smart");
                assert!(playlists[0].items.is_empty());
            }
            WorkResult::Error(error) => panic!("{error}"),
            _ => panic!("Expected the successfully created playlist"),
        }
        drop(work);
        assert!(matches!(
            replies.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn renaming_preserves_manual_order_and_existing_smart_rules() {
        let (_directory, state) = indexed_state();
        let category_id = state.library().unwrap().categories[0].id.clone();
        let mut originals = Vec::new();
        for kind in ["manual", "smart"] {
            let name = format!("Before {kind}");
            let library = state
                .mutate(Mutation::SavePlaylist {
                    id: None,
                    name: name.clone(),
                    kind: kind.into(),
                    category_id: Some(category_id.clone()),
                })
                .unwrap();
            let id = library
                .playlists
                .iter()
                .find(|p| p.name == name)
                .unwrap()
                .id
                .clone();
            if kind == "manual" {
                for video_id in ["3uCqB75sO6M", "zXGb3k-A1Vo"] {
                    state
                        .mutate(Mutation::PlaylistItem {
                            playlist_id: id.clone(),
                            video_id: video_id.into(),
                            action: "add".into(),
                        })
                        .unwrap();
                }
            } else {
                state
                    .mutate(Mutation::PlaylistItem {
                        playlist_id: id.clone(),
                        video_id: "zXGb3k-A1Vo".into(),
                        action: "remove".into(),
                    })
                    .unwrap();
            }
            originals.push(
                state
                    .library()
                    .unwrap()
                    .playlists
                    .into_iter()
                    .find(|p| p.id == id)
                    .unwrap(),
            );
        }
        let (work, replies) = worker(state);
        for original in originals {
            let name = format!("After {}", original.kind);
            assert!(
                work.send(Work::RenamePlaylist(original.id.clone(), name.clone()))
                    .is_ok()
            );
            match replies.recv_timeout(Duration::from_secs(5)).unwrap() {
                WorkResult::Library(library) => {
                    let renamed = library
                        .playlists
                        .iter()
                        .find(|p| p.id == original.id)
                        .unwrap();
                    assert_eq!(renamed.name, name);
                    assert_eq!(renamed.kind, original.kind);
                    assert_eq!(renamed.category_id, original.category_id);
                    assert_eq!(renamed.items, original.items);
                    assert_eq!(renamed.excluded, original.excluded);
                }
                WorkResult::Error(error) => panic!("{error}"),
                _ => panic!("Expected the renamed playlist"),
            }
        }
        drop(work);
        assert!(matches!(
            replies.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}
