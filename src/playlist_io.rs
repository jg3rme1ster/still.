//! Portable playlists contain public YouTube identities, never credentials or
//! temporary media URLs. Parsing finishes before a single database write occurs.
use crate::{
    domain::{Selection, select_videos},
    input,
    model::Library,
    store::Store,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_PLAYLISTS: usize = 100;
const MAX_ITEMS: usize = 20_000;
const MAX_DURATION: u64 = 31_536_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaylistFile {
    pub format: String,
    pub version: u32,
    pub playlists: Vec<PortablePlaylist>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortablePlaylist {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub items: Vec<PortableTrack>,
    #[serde(default)]
    pub excluded: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableTrack {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub duration: u64,
    #[serde(default)]
    pub category: Option<String>,
}

fn strict_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 11
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
        "Die Playlist enthält eine ungültige YouTube-ID."
    );
    Ok(())
}

impl PlaylistFile {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.format == "still-playlists" && self.version == 1,
            "Dieses Playlist-Format oder seine Version wird nicht unterstützt."
        );
        ensure!(
            !self.playlists.is_empty() && self.playlists.len() <= MAX_PLAYLISTS,
            "Eine Datei darf 1 bis {MAX_PLAYLISTS} Playlists enthalten."
        );
        let mut total = 0usize;
        for playlist in &self.playlists {
            input::name(&playlist.name, 60)?;
            ensure!(
                ["manual", "smart"].contains(&playlist.kind.as_str()),
                "Unbekannter Playlist-Typ."
            );
            if let Some(category) = &playlist.category {
                input::name(category, 40)?;
            }
            total = total
                .checked_add(playlist.items.len())
                .and_then(|n| n.checked_add(playlist.excluded.len()))
                .ok_or_else(|| anyhow::anyhow!("Die Playlist-Datei ist zu groß."))?;
            ensure!(
                total <= MAX_ITEMS,
                "Die Datei enthält mehr als {MAX_ITEMS} Titeleinträge."
            );
            let mut seen = HashSet::new();
            for track in &playlist.items {
                strict_id(&track.id)?;
                ensure!(
                    seen.insert(&track.id),
                    "Doppelte Titel-ID innerhalb einer Playlist."
                );
                if !track.title.is_empty() {
                    input::name(&track.title, 512)?;
                }
                ensure!(track.duration <= MAX_DURATION, "Ungültige Titeldauer.");
                if let Some(category) = &track.category {
                    input::name(category, 40)?;
                }
            }
            seen.clear();
            for id in &playlist.excluded {
                strict_id(id)?;
                ensure!(seen.insert(id), "Doppelte ausgeschlossene Titel-ID.");
            }
        }
        Ok(())
    }
}

fn extension(path: &Path) -> Result<String> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(
        ["json", "m3u", "m3u8"].contains(&extension.as_str()),
        "Bitte eine .json- oder .m3u8-Datei auswählen."
    );
    Ok(extension)
}

pub fn read(path: &Path) -> Result<PlaylistFile> {
    let extension = extension(path)?;
    let file = File::open(path).context("Die Playlist-Datei konnte nicht geöffnet werden.")?;
    ensure!(
        file.metadata()?.len() <= MAX_BYTES as u64,
        "Die Playlist-Datei darf höchstens 8 MiB groß sein."
    );
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_BYTES,
        "Die Playlist-Datei darf höchstens 8 MiB groß sein."
    );
    let text = std::str::from_utf8(&bytes)
        .context("Die Playlist muss UTF-8-kodiert sein.")?
        .trim_start_matches('\u{feff}');
    let result = if extension == "json" {
        serde_json::from_str(text).context("Die JSON-Playlist ist ungültig.")?
    } else {
        parse_m3u(
            text,
            path.file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("Importierte Playlist"),
        )?
    };
    result.validate()?;
    Ok(result)
}

fn parse_m3u(text: &str, fallback: &str) -> Result<PlaylistFile> {
    let mut name: String = fallback
        .chars()
        .filter(|c| !c.is_control())
        .take(60)
        .collect();
    if name.trim().is_empty() {
        name = "Importierte Playlist".into();
    }
    let mut items = Vec::new();
    let mut pending = (String::new(), 0);
    let mut seen = HashSet::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        ensure!(line.len() <= 4096, "Eine M3U-Zeile ist zu lang.");
        if let Some(value) = line.strip_prefix("#PLAYLIST:") {
            name = input::name(value, 60)?;
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            let (duration, title) = value
                .split_once(',')
                .context("Ungültige M3U-Titelangabe.")?;
            let duration: f64 = duration.parse().context("Ungültige M3U-Titeldauer.")?;
            ensure!(
                duration.is_finite() && duration >= -1.0 && duration <= MAX_DURATION as f64,
                "Ungültige M3U-Titeldauer."
            );
            pending = (title.trim().into(), duration.max(0.0) as u64);
        } else if !line.starts_with('#') {
            // Accept only stable public YouTube links, never local files,
            // arbitrary streams, authenticated URLs or downloaded media URLs.
            if line.contains("://") {
                let url = url::Url::parse(line)?;
                ensure!(
                    url.username().is_empty() && url.password().is_none() && url.port().is_none(),
                    "Die M3U darf nur öffentliche YouTube-Links enthalten."
                );
            }
            let id = input::video_id(line)?;
            let (title, duration) = std::mem::take(&mut pending);
            if seen.insert(id.clone()) {
                items.push(PortableTrack {
                    id,
                    title,
                    duration,
                    category: None,
                });
                ensure!(items.len() <= MAX_ITEMS, "Die M3U enthält zu viele Titel.");
            }
        }
    }
    Ok(PlaylistFile {
        format: "still-playlists".into(),
        version: 1,
        playlists: vec![PortablePlaylist {
            name,
            kind: "manual".into(),
            category: None,
            items,
            excluded: Vec::new(),
        }],
    })
}

fn export_title(title: &str) -> String {
    title
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect::<String>()
        .trim()
        .into()
}

pub fn from_library(library: &Library, playlist_id: Option<&str>) -> Result<PlaylistFile> {
    let mut playlists = Vec::new();
    let category = |id: Option<&str>| {
        id.and_then(|id| library.categories.iter().find(|c| c.id == id))
            .map(|c| c.name.clone())
    };
    let videos: HashMap<_, _> = library.videos.iter().map(|v| (v.id.as_str(), v)).collect();
    for playlist in library
        .playlists
        .iter()
        .filter(|p| playlist_id.is_none_or(|id| id == p.id))
    {
        // A smart list retains its rule and a snapshot. Its imported snapshot
        // supplies immediately playable identities even in an empty library.
        let ids = if playlist.kind == "manual" {
            playlist.items.clone()
        } else {
            let mut ids: Vec<_> = select_videos(
                library,
                &Selection {
                    playlist_id: Some(playlist.id.clone()),
                    ..Default::default()
                },
            )
            .into_iter()
            .map(|v| v.id)
            .collect();
            // Keep excluded identities too, so restoring a rule exclusion in
            // the imported list works without first indexing its old channel.
            for id in &playlist.excluded {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            ids
        };
        let items = ids
            .into_iter()
            .map(|id| {
                let video = videos.get(id.as_str());
                PortableTrack {
                    title: video.map(|v| export_title(&v.title)).unwrap_or_default(),
                    duration: video.map(|v| v.duration.min(MAX_DURATION)).unwrap_or(0),
                    category: category(video.and_then(|v| v.category_id.as_deref())),
                    id,
                }
            })
            .collect();
        playlists.push(PortablePlaylist {
            name: playlist.name.clone(),
            kind: playlist.kind.clone(),
            category: category(playlist.category_id.as_deref()),
            items,
            excluded: playlist.excluded.clone(),
        });
    }
    let file = PlaylistFile {
        format: "still-playlists".into(),
        version: 1,
        playlists,
    };
    file.validate()?;
    Ok(file)
}

/// Write through a sibling temporary file so a failed export leaves the user's
/// previous file untouched. Only the chosen destination is replaced.
pub fn write(path: &Path, file: &PlaylistFile) -> Result<usize> {
    file.validate()?;
    let extension = extension(path)?;
    let bytes = if extension == "json" {
        serde_json::to_vec_pretty(file)?
    } else {
        ensure!(
            file.playlists.len() == 1,
            "M3U8 speichert eine einzelne Playlist. Für alle Playlists bitte JSON verwenden."
        );
        let playlist = &file.playlists[0];
        let mut text = format!("#EXTM3U\n#PLAYLIST:{}\n", playlist.name);
        for track in playlist
            .items
            .iter()
            .filter(|track| playlist.kind != "smart" || !playlist.excluded.contains(&track.id))
        {
            text.push_str(&format!(
                "#EXTINF:{},{}\nhttps://www.youtube.com/watch?v={}\n",
                track.duration, track.title, track.id
            ));
        }
        text.into_bytes()
    };
    ensure!(
        bytes.len() <= MAX_BYTES,
        "Die Playlist-Datei überschreitet 8 MiB."
    );
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temporary = parent.join(format!(".{}.tmp", input::identifier("still-playlist")));
    let _cleanup = Temporary(temporary.clone());
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .context("Die Playlist-Datei konnte nicht geschrieben werden.")?;
    output.write_all(&bytes)?;
    output.sync_all()?;
    drop(output);
    fs::rename(&temporary, path).context("Die Playlist-Datei konnte nicht ersetzt werden.")?;
    Ok(file.playlists.len())
}

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn category_id(tx: &Transaction<'_>, label: Option<&str>) -> Result<Option<String>> {
    let Some(label) = label else {
        return Ok(None);
    };
    let label = input::name(label, 40)?;
    if let Some(id) = tx
        .query_row(
            "SELECT id FROM categories WHERE name=?1 COLLATE NOCASE",
            [&label],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(Some(id));
    }
    let id = input::identifier("category");
    tx.execute(
        "INSERT INTO categories(id,name) VALUES(?1,?2)",
        params![id, label],
    )?;
    Ok(Some(id))
}

impl Store {
    /// Additive import: never overwrite an existing list or personal removal.
    /// Every category, title and list is committed together or rolled back.
    pub fn import_playlists(&mut self, file: &PlaylistFile) -> Result<usize> {
        file.validate()?;
        let tx = self.connection.transaction()?;
        for playlist in &file.playlists {
            let id = input::identifier("playlist");
            let category = category_id(&tx, playlist.category.as_deref())?;
            tx.execute(
                "INSERT INTO playlists(id,name,kind,category_id) VALUES(?1,?2,?3,?4)",
                params![id, playlist.name.trim(), playlist.kind, category],
            )?;
            for (index, track) in playlist.items.iter().enumerate() {
                let track_category = category_id(&tx, track.category.as_deref())?.or_else(|| {
                    if playlist.kind == "smart" {
                        category.clone()
                    } else {
                        None
                    }
                });
                let title = if track.title.trim().is_empty() {
                    format!("YouTube · {}", track.id)
                } else {
                    track.title.trim().into()
                };
                tx.execute("INSERT OR IGNORE INTO imported_tracks(id,title,duration,category_id) VALUES(?1,?2,?3,?4)",
                    params![track.id, title, track.duration, track_category])?;
                tx.execute(
                    "INSERT INTO playlist_entries(playlist_id,video_id,ordinal) VALUES(?1,?2,?3)",
                    params![id, track.id, index as i64],
                )?;
            }
            for excluded in &playlist.excluded {
                tx.execute(
                    "INSERT INTO playlist_exclusions(playlist_id,video_id) VALUES(?1,?2)",
                    params![id, excluded],
                )?;
            }
        }
        tx.commit()?;
        Ok(file.playlists.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::can_play,
        model::{Metadata, Mutation},
    };

    fn sample() -> PlaylistFile {
        PlaylistFile {
            format: "still-playlists".into(),
            version: 1,
            playlists: vec![PortablePlaylist {
                name: "Nacht".into(),
                kind: "manual".into(),
                category: None,
                items: vec![
                    PortableTrack {
                        id: "zXGb3k-A1Vo".into(),
                        title: "Nachtmusik".into(),
                        duration: 150,
                        category: Some("Eigener Stil".into()),
                    },
                    PortableTrack {
                        id: "3uCqB75sO6M".into(),
                        title: String::new(),
                        duration: 0,
                        category: None,
                    },
                ],
                excluded: Vec::new(),
            }],
        }
    }

    #[test]
    fn json_roundtrip_preserves_order_and_import_works_without_indexing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("playlists.json");
        let file = sample();
        write(&path, &file).unwrap();
        let mut store = Store::open(&directory.path().join("library.sqlite")).unwrap();
        let before = store.channels().unwrap().len();
        store.import_playlists(&read(&path).unwrap()).unwrap();
        let library = store.library(false, directory.path()).unwrap();
        assert_eq!(library.channels.len(), before);
        assert_eq!(
            library.playlists[0].items,
            vec!["zXGb3k-A1Vo", "3uCqB75sO6M"]
        );
        assert!(
            library
                .videos
                .iter()
                .all(|v| v.channel_id.is_none() && can_play(v))
        );
        assert!(library.videos[1].title.contains("3uCqB75sO6M"));
        let exported = from_library(&library, None).unwrap();
        assert_eq!(
            exported.playlists[0].items[0].category.as_deref(),
            Some("Eigener Stil")
        );
        drop(store);
        assert_eq!(
            Store::open(&directory.path().join("library.sqlite"))
                .unwrap()
                .library(false, directory.path())
                .unwrap()
                .videos
                .len(),
            2
        );
    }

    #[test]
    fn import_is_atomic_even_when_a_database_write_fails_mid_file() {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        store.connection.execute_batch("CREATE TRIGGER reject_import BEFORE INSERT ON imported_tracks WHEN NEW.id='3uCqB75sO6M' BEGIN SELECT RAISE(ABORT, 'test rollback'); END;").unwrap();
        assert!(store.import_playlists(&sample()).is_err());
        let library = store.library(false, Path::new(".")).unwrap();
        assert!(library.playlists.is_empty() && library.videos.is_empty());
        assert!(!library.categories.iter().any(|c| c.name == "Eigener Stil"));
    }

    #[test]
    fn imported_identity_survives_metadata_expiry_and_channel_removal_without_reviving_removed_tracks()
     {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        store.import_playlists(&sample()).unwrap();
        store
            .apply(Mutation::RemoveVideo {
                video_id: "zXGb3k-A1Vo".into(),
            })
            .unwrap();
        store
            .save_metadata(
                "seed-3",
                &[Metadata {
                    id: "zXGb3k-A1Vo".into(),
                    title: "Frisch".into(),
                    upload: Default::default(),
                    duration: 250,
                    live_status: "none".into(),
                    embeddable: false,
                }],
            )
            .unwrap();
        assert_eq!(
            store.library(false, Path::new(".")).unwrap().videos[0].title,
            "Frisch"
        );
        store
            .connection
            .execute("UPDATE videos SET cached_at=1", [])
            .unwrap();
        store.purge_expired().unwrap();
        store
            .apply(Mutation::RemoveChannel {
                id: "seed-3".into(),
            })
            .unwrap();
        let library = store.library(false, Path::new(".")).unwrap();
        assert_eq!(library.playlists[0].items.len(), 2);
        assert!(library.videos[0].removed && !can_play(&library.videos[0]));
        assert!(library.videos[0].channel_id.is_none());
    }

    #[test]
    fn smart_rule_and_exclusions_roundtrip_and_files_reject_unsafe_inputs() {
        let mut file = sample();
        file.playlists[0].kind = "smart".into();
        file.playlists[0].category = Some("Eigener Stil".into());
        file.playlists[0].excluded = vec!["3uCqB75sO6M".into()];
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        store.import_playlists(&file).unwrap();
        let exported = from_library(&store.library(false, Path::new(".")).unwrap(), None).unwrap();
        assert_eq!(exported.playlists[0].kind, "smart");
        assert_eq!(exported.playlists[0].category, file.playlists[0].category);
        assert_eq!(exported.playlists[0].excluded, file.playlists[0].excluded);
        assert_eq!(exported.playlists[0].items.len(), 2);
        assert!(
            parse_m3u(
                "#EXTM3U\nhttps://media.example/stream?token=secret",
                "Import"
            )
            .is_err()
        );
        assert!(
            parse_m3u(
                "https://user:secret@youtube.com/watch?v=zXGb3k-A1Vo",
                "Import"
            )
            .is_err()
        );
        file.version = 2;
        assert!(store.import_playlists(&file).is_err());
    }

    #[test]
    fn m3u8_roundtrip_and_bounded_reading() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nacht.m3u8");
        write(&path, &sample()).unwrap();
        let file = read(&path).unwrap();
        assert_eq!(file.playlists[0].name, "Nacht");
        assert_eq!(
            file.playlists[0]
                .items
                .iter()
                .map(|v| v.id.as_str())
                .collect::<Vec<_>>(),
            vec!["zXGb3k-A1Vo", "3uCqB75sO6M"]
        );
        let large = File::create(directory.path().join("large.json")).unwrap();
        large.set_len(MAX_BYTES as u64 + 1).unwrap();
        assert!(read(&directory.path().join("large.json")).is_err());
    }
}
