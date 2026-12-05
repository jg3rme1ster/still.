use crate::input::{channel_url, identifier, name, now};
use crate::model::*;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use std::{collections::HashMap, path::Path};

pub struct Store {
    pub connection: Connection,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum CachedVideo {
    Hidden,
    HiddenWithoutSource,
    Current,
    Stale,
    Broadcast,
}

pub struct ChannelIndex(HashMap<String, CachedVideo>);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum IndexChange {
    New,
    Refresh,
    LinkHidden,
    Skip,
}

impl ChannelIndex {
    pub fn classify(&self, id: &str, broadcast: bool) -> IndexChange {
        match self.0.get(id) {
            None => IndexChange::New,
            Some(CachedVideo::Hidden) => IndexChange::Skip,
            Some(CachedVideo::HiddenWithoutSource) => IndexChange::LinkHidden,
            Some(CachedVideo::Current) if !broadcast => IndexChange::Skip,
            Some(_) => IndexChange::Refresh,
        }
    }

    pub fn broadcasts(&self) -> impl Iterator<Item = &String> {
        self.0
            .iter()
            .filter(|(_, s)| **s == CachedVideo::Broadcast)
            .map(|(id, _)| id)
    }
}

fn update_saved_link(tx: &rusqlite::Transaction<'_>, video: &Metadata) -> Result<()> {
    let updated = tx.execute(
        "UPDATE saved_links SET live_status=?2,checked_at=?3 WHERE id=?1",
        params![video.id, video.live_status, now()],
    )?;
    if updated != 0 {
        tx.execute(
            "UPDATE imported_tracks SET title=?2,duration=?3 WHERE id=?1",
            params![video.id, video.title, video.duration],
        )?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Seed {
    categories: Vec<Category>,
    channels: Vec<SeedChannel>,
}
#[derive(Deserialize)]
struct SeedChannel {
    name: String,
    url: String,
    category: String,
    enabled: bool,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut store = Self {
            connection: Connection::open(path)
                .context("Die Bibliothek konnte nicht geöffnet werden.")?,
        };
        store
            .connection
            .busy_timeout(std::time::Duration::from_secs(5))?;
        store.connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS categories(id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE, description TEXT NOT NULL DEFAULT '');
            CREATE TABLE IF NOT EXISTS channels(id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT NOT NULL UNIQUE COLLATE NOCASE,
              category_id TEXT REFERENCES categories(id) ON DELETE SET NULL, enabled INTEGER NOT NULL DEFAULT 1, favorite INTEGER NOT NULL DEFAULT 0,
              yt_id TEXT UNIQUE, uploads_id TEXT, api_title TEXT, metadata_at INTEGER, last_indexed INTEGER, last_error TEXT);
            CREATE TABLE IF NOT EXISTS videos(id TEXT PRIMARY KEY, channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
              title TEXT NOT NULL, duration INTEGER NOT NULL, live_status TEXT NOT NULL, embeddable INTEGER NOT NULL, cached_at INTEGER NOT NULL,
              published_at INTEGER, channel_position INTEGER);
            CREATE INDEX IF NOT EXISTS videos_channel ON videos(channel_id);
            CREATE INDEX IF NOT EXISTS videos_cache ON videos(cached_at);
            CREATE TABLE IF NOT EXISTS video_prefs(video_id TEXT PRIMARY KEY, category_id TEXT REFERENCES categories(id) ON DELETE SET NULL,
              favorite INTEGER NOT NULL DEFAULT 0, blocked INTEGER NOT NULL DEFAULT 0, position REAL NOT NULL DEFAULT 0, last_played INTEGER NOT NULL DEFAULT 0,
              removed INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS video_sources(video_id TEXT PRIMARY KEY,
              channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE);
            CREATE INDEX IF NOT EXISTS video_sources_channel ON video_sources(channel_id);
            CREATE TABLE IF NOT EXISTS imported_tracks(id TEXT PRIMARY KEY, title TEXT NOT NULL,
              duration INTEGER NOT NULL DEFAULT 0, category_id TEXT REFERENCES categories(id) ON DELETE SET NULL);
            CREATE TABLE IF NOT EXISTS saved_links(id TEXT PRIMARY KEY REFERENCES imported_tracks(id) ON DELETE CASCADE,
              live_status TEXT NOT NULL DEFAULT 'none', checked_at INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS playlists(id TEXT PRIMARY KEY, name TEXT NOT NULL,
              kind TEXT NOT NULL CHECK(kind IN ('smart','manual')), category_id TEXT REFERENCES categories(id) ON DELETE SET NULL);
            CREATE TABLE IF NOT EXISTS playlist_entries(playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
              video_id TEXT NOT NULL, ordinal INTEGER NOT NULL, PRIMARY KEY(playlist_id,video_id));
            CREATE TABLE IF NOT EXISTS playlist_exclusions(playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
              video_id TEXT NOT NULL, PRIMARY KEY(playlist_id,video_id));
            CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);")?;
        store.seed()?;
        store.migrate_library()?;
        store.purge_expired()?;
        Ok(store)
    }

    fn seed(&mut self) -> Result<()> {
        let seeded: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE key='seeded')",
            [],
            |r| r.get(0),
        )?;
        if seeded {
            return Ok(());
        }
        let seed: Seed = serde_json::from_str(include_str!("../kanaele-und-kategorien.json"))?;
        let tx = self.connection.transaction()?;
        for category in &seed.categories {
            tx.execute(
                "INSERT OR IGNORE INTO categories(id,name,description) VALUES(?1,?2,?3)",
                params![category.id, category.name, category.description],
            )?;
        }
        for (index, channel) in seed.channels.iter().enumerate() {
            tx.execute(
                "INSERT INTO channels(id,name,url,category_id,enabled) VALUES(?1,?2,?3,?4,?5)",
                params![
                    format!("seed-{index}"),
                    channel.name,
                    channel_url(&channel.url)?,
                    channel.category,
                    channel.enabled
                ],
            )?;
        }
        tx.execute("INSERT INTO settings(key,value) VALUES('seeded','1')", [])?;
        tx.commit()?;
        Ok(())
    }

    fn migrate_library(&mut self) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (table, column, ddl) in [
            (
                "video_prefs",
                "removed",
                "ALTER TABLE video_prefs ADD COLUMN removed INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "channels",
                "favorite",
                "ALTER TABLE channels ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "videos",
                "published_at",
                "ALTER TABLE videos ADD COLUMN published_at INTEGER",
            ),
            (
                "videos",
                "channel_position",
                "ALTER TABLE videos ADD COLUMN channel_position INTEGER",
            ),
        ] {
            let present: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
                [table, column],
                |row| row.get(0),
            )?;
            if !present {
                tx.execute(ddl, [])?;
            }
        }
        // Keep identities independently of expiring YouTube metadata, so deleting
        // a source can also clean its playlist references after cache expiry.
        tx.execute("INSERT OR IGNORE INTO video_sources(video_id,channel_id) SELECT id,channel_id FROM videos", [])?;
        let separated: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE key='library_separation_v1')",
            [],
            |r| r.get(0),
        )?;
        if !separated {
            let seed: Seed = serde_json::from_str(include_str!("../kanaele-und-kategorien.json"))?;
            // Old releases generated a playlist for every category. Remove only
            // recognizably untouched defaults; preserve every customized list.
            for category in &seed.categories {
                tx.execute("DELETE FROM playlists WHERE id=?1 AND name=?2 AND kind='smart' AND category_id=?3
                    AND NOT EXISTS(SELECT 1 FROM playlist_entries WHERE playlist_id=?1)
                    AND NOT EXISTS(SELECT 1 FROM playlist_exclusions WHERE playlist_id=?1)",
                    params![format!("smart-{}", category.id), category.name, category.id])?;
            }
            tx.execute(
                "INSERT INTO settings(key,value) VALUES('library_separation_v1','1')",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// API metadata is a refreshable cache. Personal tags, playlist references,
    /// favorites and listening positions live separately and survive expiry.
    pub fn purge_expired(&self) -> Result<()> {
        let cutoff = now() - 30 * 24 * 60 * 60;
        self.connection
            .execute("DELETE FROM videos WHERE cached_at < ?1", [cutoff])?;
        self.connection.execute("UPDATE channels SET api_title=NULL,uploads_id=NULL,metadata_at=NULL WHERE metadata_at < ?1", [cutoff])?;
        Ok(())
    }

    pub fn settings(&self) -> Result<Settings> {
        let value: Option<String> = self
            .connection
            .query_row("SELECT value FROM settings WHERE key='app'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(value
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default())
    }

    pub fn navigation(&self) -> Result<LibraryNavigation> {
        let value: Option<String> = self
            .connection
            .query_row(
                "SELECT value FROM settings WHERE key='library_navigation'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default())
    }

    pub fn save_navigation(&self, navigation: &LibraryNavigation) -> Result<()> {
        self.connection.execute(
            "INSERT INTO settings(key,value) VALUES('library_navigation',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [serde_json::to_string(navigation)?],
        )?;
        Ok(())
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        if settings.volume > 100
            || ![0, 50, 200, 1000].contains(&settings.max_videos)
            || !["auto", "dark", "light"].contains(&settings.theme.as_str())
            || !["yt_dlp", "api"].contains(&settings.index_backend.as_str())
        {
            bail!("Die Einstellungen enthalten einen ungültigen Wert.");
        }
        self.connection.execute("INSERT INTO settings(key,value) VALUES('app',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [serde_json::to_string(settings)?])?;
        Ok(())
    }

    pub fn channels(&self) -> Result<Vec<Channel>> {
        let mut query = self.connection.prepare("SELECT c.id,COALESCE(c.api_title,c.name),c.url,c.category_id,c.enabled,c.yt_id,c.uploads_id,c.last_indexed,c.last_error,
            (SELECT count(*) FROM videos v LEFT JOIN video_prefs p ON p.video_id=v.id WHERE v.channel_id=c.id AND COALESCE(p.removed,0)=0),c.favorite FROM channels c ORDER BY c.name COLLATE NOCASE")?;
        Ok(query
            .query_map([], |r| {
                Ok(Channel {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    url: r.get(2)?,
                    category_id: r.get(3)?,
                    enabled: r.get(4)?,
                    yt_id: r.get(5)?,
                    uploads_id: r.get(6)?,
                    last_indexed: r.get(7)?,
                    last_error: r.get(8)?,
                    video_count: r.get(9)?,
                    favorite: r.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn library(&self, key_configured: bool, data_directory: &Path) -> Result<Library> {
        self.purge_expired()?;
        let categories = self
            .connection
            .prepare("SELECT id,name,description FROM categories ORDER BY rowid")?
            .query_map([], |r| {
                Ok(Category {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    description: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut videos = self.connection.prepare("WITH display_videos AS (
             SELECT id,channel_id,title,duration,live_status,embeddable,cached_at,published_at,channel_position,rowid AS sort_order FROM videos
             UNION ALL
             SELECT s.video_id,s.channel_id,COALESCE(i.title,'YouTube · ' || s.video_id),
                    COALESCE(i.duration,0),COALESCE(l.live_status,'none'),1,0,NULL,NULL,0
             FROM video_sources s JOIN video_prefs p ON p.video_id=s.video_id
             LEFT JOIN imported_tracks i ON i.id=s.video_id LEFT JOIN saved_links l ON l.id=s.video_id
             WHERE (p.removed OR p.blocked) AND NOT EXISTS(SELECT 1 FROM videos v WHERE v.id=s.video_id))
             SELECT v.id,v.channel_id,v.title,v.duration,v.live_status,v.embeddable,COALESCE(p.category_id,c.category_id,i.category_id),p.category_id,
             COALESCE(p.favorite,0),COALESCE(p.blocked,0),COALESCE(p.position,0),COALESCE(p.last_played,0),COALESCE(p.removed,0),v.published_at,v.channel_position
             FROM display_videos v JOIN channels c ON c.id=v.channel_id LEFT JOIN video_prefs p ON p.video_id=v.id
             LEFT JOIN imported_tracks i ON i.id=v.id ORDER BY v.cached_at DESC,v.sort_order DESC")?
            .query_map([], |r| Ok(Video {id:r.get(0)?,channel_id:r.get(1)?,title:r.get(2)?,duration:r.get(3)?,live_status:r.get(4)?,embeddable:r.get(5)?,category_id:r.get(6)?,own_category_id:r.get(7)?,favorite:r.get(8)?,blocked:r.get(9)?,position:r.get(10)?,last_played:r.get(11)?,removed:r.get(12)?,published_at:r.get(13)?,channel_position:r.get(14)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        // Playlist imports are user-owned identities, not channel subscriptions
        // or expiring API metadata. Fresh channel metadata wins when available.
        videos.extend(self.connection.prepare("SELECT i.id,i.title,i.duration,COALESCE(p.category_id,i.category_id),p.category_id,
            COALESCE(p.favorite,0),COALESCE(p.blocked,0),COALESCE(p.position,0),COALESCE(p.last_played,0),COALESCE(p.removed,0),
            COALESCE(s.live_status,'none') FROM imported_tracks i LEFT JOIN video_prefs p ON p.video_id=i.id
            LEFT JOIN saved_links s ON s.id=i.id
            WHERE NOT EXISTS(SELECT 1 FROM videos v WHERE v.id=i.id)
             AND NOT ((COALESCE(p.removed,0) OR COALESCE(p.blocked,0)) AND EXISTS
                      (SELECT 1 FROM video_sources s WHERE s.video_id=i.id)) ORDER BY i.rowid")?
            .query_map([], |r| Ok(Video { id:r.get(0)?, channel_id:None, title:r.get(1)?, duration:r.get(2)?,
                live_status:r.get(10)?, embeddable:true, published_at:None, channel_position:None, category_id:r.get(3)?, own_category_id:r.get(4)?,
                favorite:r.get(5)?, blocked:r.get(6)?, position:r.get(7)?, last_played:r.get(8)?, removed:r.get(9)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?);
        let mut playlists = self
            .connection
            .prepare("SELECT id,name,kind,category_id FROM playlists ORDER BY rowid")?
            .query_map([], |r| {
                Ok(Playlist {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    kind: r.get(2)?,
                    category_id: r.get(3)?,
                    items: vec![],
                    excluded: vec![],
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for playlist in &mut playlists {
            playlist.items = self.entries(&playlist.id)?;
            playlist.excluded = self
                .connection
                .prepare("SELECT video_id FROM playlist_exclusions WHERE playlist_id=?1")?
                .query_map([&playlist.id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
        }
        Ok(Library {
            saved_links: self
                .connection
                .prepare("SELECT id FROM saved_links")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
            categories,
            channels: self.channels()?,
            videos,
            playlists,
            settings: self.settings()?,
            key_configured,
            data_directory: data_directory.to_string_lossy().into_owned(),
        })
    }

    fn entries(&self, id: &str) -> Result<Vec<String>> {
        Ok(self
            .connection
            .prepare("SELECT video_id FROM playlist_entries WHERE playlist_id=?1 ORDER BY ordinal")?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn require_category(&self, id: &Option<String>) -> Result<()> {
        if let Some(id) = id {
            let exists: bool = self.connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM categories WHERE id=?1)",
                [id],
                |r| r.get(0),
            )?;
            if !exists {
                bail!("Diese Kategorie ist nicht mehr vorhanden.");
            }
        }
        Ok(())
    }

    pub fn apply(&mut self, mutation: Mutation) -> Result<()> {
        match mutation {
            Mutation::AddChannel { url, category_id } => {
                let url = channel_url(&url)?;
                self.require_category(&category_id)?;
                let exists: bool = self.connection.query_row(
                    "SELECT EXISTS(SELECT 1 FROM channels WHERE url=?1)",
                    [&url],
                    |r| r.get(0),
                )?;
                if exists {
                    bail!("Dieser Kanal steht bereits in deiner Liste.");
                }
                let title = url
                    .rsplit('/')
                    .next()
                    .unwrap_or("Neuer Kanal")
                    .trim_start_matches('@');
                self.connection.execute(
                    "INSERT INTO channels(id,name,url,category_id) VALUES(?1,?2,?3,?4)",
                    params![identifier("channel"), title, url, category_id],
                )?;
            }
            Mutation::UpdateChannel {
                id,
                category_id,
                enabled,
            } => {
                self.require_category(&category_id)?;
                self.connection.execute(
                    "UPDATE channels SET category_id=?2,enabled=?3 WHERE id=?1",
                    params![id, category_id, enabled],
                )?;
            }
            Mutation::ToggleChannelFavorite { id } => {
                if self.connection.execute(
                    "UPDATE channels SET favorite=NOT favorite WHERE id=?1",
                    [id],
                )? == 0
                {
                    bail!("Kanal nicht mehr vorhanden.");
                }
            }
            Mutation::RemoveChannel { id } => {
                let tx = self.connection.transaction()?;
                tx.execute("DELETE FROM playlist_entries WHERE video_id IN(SELECT video_id FROM video_sources WHERE channel_id=?1)
                    AND video_id NOT IN(SELECT id FROM imported_tracks)", [&id])?;
                tx.execute("DELETE FROM playlist_exclusions WHERE video_id IN(SELECT video_id FROM video_sources WHERE channel_id=?1)
                    AND video_id NOT IN(SELECT id FROM imported_tracks)", [&id])?;
                // Personal exclusions, favorites and positions are deliberately
                // retained in case this channel is added again in the future.
                tx.execute("DELETE FROM channels WHERE id=?1", [&id])?;
                tx.commit()?;
            }
            Mutation::SaveCategory { id, name: label } => {
                let label = name(&label, 40)?;
                if let Some(id) = id {
                    self.connection.execute(
                        "UPDATE categories SET name=?2 WHERE id=?1",
                        params![id, label],
                    )?;
                } else {
                    self.connection.execute(
                        "INSERT INTO categories(id,name) VALUES(?1,?2)",
                        params![identifier("category"), label],
                    )?;
                }
            }
            Mutation::DeleteCategory { id } => {
                let used:bool=self.connection.query_row("SELECT EXISTS(SELECT 1 FROM channels WHERE category_id=?1 UNION ALL SELECT 1 FROM playlists WHERE category_id=?1 UNION ALL SELECT 1 FROM video_prefs WHERE category_id=?1 UNION ALL SELECT 1 FROM imported_tracks WHERE category_id=?1)",[&id],|r|r.get(0))?;
                if used {
                    bail!(
                        "Diese Kategorie wird noch verwendet. Ordne die betreffenden Kanäle, Videos und Playlists zuerst einer anderen Kategorie zu."
                    );
                }
                self.connection
                    .execute("DELETE FROM categories WHERE id=?1", [id])?;
            }
            Mutation::SavePlaylist {
                id,
                name: label,
                kind,
                category_id,
            } => {
                let label = name(&label, 60)?;
                self.require_category(&category_id)?;
                if !["smart", "manual"].contains(&kind.as_str()) {
                    bail!("Unbekannter Playlist-Typ.");
                }
                if let Some(id) = id {
                    self.connection.execute(
                        "UPDATE playlists SET name=?2,kind=?3,category_id=?4 WHERE id=?1",
                        params![id, label, kind, category_id],
                    )?;
                } else {
                    self.connection.execute(
                        "INSERT INTO playlists(id,name,kind,category_id) VALUES(?1,?2,?3,?4)",
                        params![identifier("playlist"), label, kind, category_id],
                    )?;
                }
            }
            Mutation::DeletePlaylist { id } => {
                self.connection
                    .execute("DELETE FROM playlists WHERE id=?1", [id])?;
            }
            Mutation::PlaylistItem {
                playlist_id,
                video_id,
                action,
            } => {
                let video_id = crate::input::video_id(&video_id)?;
                let kind: String = self
                    .connection
                    .query_row(
                        "SELECT kind FROM playlists WHERE id=?1",
                        [&playlist_id],
                        |r| r.get(0),
                    )
                    .context("Die Playlist ist nicht mehr vorhanden.")?;
                if kind == "smart" {
                    match action.as_str() {
                        "remove" => {
                            self.connection.execute(
                                "INSERT OR IGNORE INTO playlist_exclusions VALUES(?1,?2)",
                                params![playlist_id, video_id],
                            )?;
                        }
                        "restore" => {
                            self.connection.execute("DELETE FROM playlist_exclusions WHERE playlist_id=?1 AND video_id=?2",params![playlist_id,video_id])?;
                        }
                        _ => {
                            bail!("Die Reihenfolge einer Smart-Playlist wird automatisch bestimmt.")
                        }
                    }
                } else {
                    let mut items = self.entries(&playlist_id)?;
                    let at = items.iter().position(|v| v == &video_id);
                    match action.as_str() {
                        "add" => {
                            if at.is_none() {
                                items.push(video_id.clone());
                            }
                        }
                        "remove" => items.retain(|v| v != &video_id),
                        "up" => {
                            if let Some(i) = at.filter(|i| *i > 0) {
                                items.swap(i, i - 1);
                            }
                        }
                        "down" => {
                            if let Some(i) = at.filter(|i| *i + 1 < items.len()) {
                                items.swap(i, i + 1);
                            }
                        }
                        _ => bail!("Unbekannte Playlist-Aktion."),
                    }
                    let tx = self.connection.transaction()?;
                    if action == "add" {
                        // A direct YouTube link added to a list is usable before
                        // any channel has been indexed; do not invent a channel.
                        tx.execute(
                            "INSERT OR IGNORE INTO imported_tracks(id,title)
                            SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM videos WHERE id=?1)",
                            params![video_id, format!("YouTube · {video_id}")],
                        )?;
                    }
                    tx.execute(
                        "DELETE FROM playlist_entries WHERE playlist_id=?1",
                        [&playlist_id],
                    )?;
                    for (i, item) in items.iter().enumerate() {
                        tx.execute(
                            "INSERT INTO playlist_entries VALUES(?1,?2,?3)",
                            params![playlist_id, item, i as i64],
                        )?;
                    }
                    tx.commit()?;
                }
            }
            Mutation::SetVideoCategory {
                video_id,
                category_id,
            } => {
                self.require_category(&category_id)?;
                self.connection.execute("INSERT INTO video_prefs(video_id,category_id) VALUES(?1,?2) ON CONFLICT(video_id) DO UPDATE SET category_id=excluded.category_id",params![video_id,category_id])?;
            }
            Mutation::ToggleFavorite { video_id } => {
                let video_id = crate::input::video_id(&video_id)?;
                let tx = self.connection.transaction()?;
                tx.execute("INSERT INTO video_prefs(video_id,favorite) VALUES(?1,1) ON CONFLICT(video_id) DO UPDATE SET favorite=NOT favorite", [&video_id])?;
                // A favorited direct link needs a library identity, just like a
                // playlist import. Never replace metadata or create a channel;
                // switching an old favorite off must not resurrect its title.
                tx.execute(
                    "INSERT OR IGNORE INTO imported_tracks(id,title)
                    SELECT ?1,?2 WHERE EXISTS(SELECT 1 FROM video_prefs WHERE video_id=?1 AND favorite=1)
                    AND NOT EXISTS(SELECT 1 FROM videos WHERE id=?1)",
                    params![video_id, format!("YouTube · {video_id}")],
                )?;
                tx.commit()?;
            }
            Mutation::ToggleBlock { video_id } => {
                self.connection.execute("INSERT INTO video_prefs(video_id,blocked) VALUES(?1,1) ON CONFLICT(video_id) DO UPDATE SET blocked=NOT blocked",[video_id])?;
            }
            Mutation::RemoveVideo { video_id } => {
                let video_id = crate::input::video_id(&video_id)?;
                // A durable preference, not a metadata deletion: refreshing a
                // channel cannot silently bring an unwanted track back.
                self.connection.execute("INSERT INTO video_prefs(video_id,removed) VALUES(?1,1) ON CONFLICT(video_id) DO UPDATE SET removed=1", [video_id])?;
            }
            Mutation::RestoreVideo { video_id } => {
                let video_id = crate::input::video_id(&video_id)?;
                let tx = self.connection.transaction()?;
                // Restoring an expired, hidden identity makes it playable at once.
                // The next index can replace the local placeholder with fresh metadata.
                tx.execute("INSERT OR IGNORE INTO videos(id,channel_id,title,duration,live_status,embeddable,cached_at)
                    SELECT s.video_id,s.channel_id,COALESCE(i.title,'YouTube · ' || s.video_id),
                           COALESCE(i.duration,0),COALESCE(l.live_status,'none'),1,?2
                    FROM video_sources s JOIN video_prefs p ON p.video_id=s.video_id
                    LEFT JOIN imported_tracks i ON i.id=s.video_id LEFT JOIN saved_links l ON l.id=s.video_id
                    WHERE s.video_id=?1 AND (p.removed OR p.blocked)", params![video_id,now()])?;
                tx.execute(
                    "UPDATE video_prefs SET removed=0 WHERE video_id=?1",
                    [video_id],
                )?;
                tx.commit()?;
            }
            Mutation::SavePosition { video_id, seconds } => {
                if !seconds.is_finite() || seconds < 0.0 {
                    bail!("Ungültige Wiedergabeposition.");
                }
                let metadata: Option<(u64, String)> = self
                    .connection
                    .query_row(
                        "SELECT duration,live_status FROM videos WHERE id=?1
                         UNION ALL SELECT i.duration,COALESCE(s.live_status,'none') FROM imported_tracks i
                         LEFT JOIN saved_links s ON s.id=i.id WHERE i.id=?1 LIMIT 1",
                        [&video_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let position = match metadata {
                    Some((duration, live)) if live == "none" => seconds.min(if duration == 0 {
                        31_536_000.0
                    } else {
                        duration as f64
                    }),
                    _ => 0.0,
                };
                self.connection.execute("INSERT INTO video_prefs(video_id,position,last_played) VALUES(?1,?2,?3) ON CONFLICT(video_id) DO UPDATE SET position=excluded.position,last_played=excluded.last_played",params![video_id,position,now()])?;
            }
        }
        Ok(())
    }

    pub fn resolved_channel(
        &self,
        internal_id: &str,
        youtube_id: &str,
        uploads: Option<&str>,
        title: &str,
    ) -> Result<()> {
        let duplicate: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM channels WHERE yt_id=?1 AND id<>?2)",
            params![youtube_id, internal_id],
            |r| r.get(0),
        )?;
        if duplicate {
            bail!(
                "Dieser YouTube-Kanal ist bereits unter einem anderen Link in deiner Liste vorhanden."
            );
        }
        self.connection.execute("UPDATE channels SET yt_id=?2,uploads_id=COALESCE(?3,uploads_id),api_title=?4,metadata_at=?5,last_error=NULL WHERE id=?1",params![internal_id,youtube_id,uploads,title,now()])?;
        Ok(())
    }

    /// A saved link survives channel deletion and expiry, even when the video
    /// was already indexed. Only an explicit add creates this membership.
    pub fn save_link(&mut self, value: &str) -> Result<String> {
        let id = crate::input::video_id(value)?;
        let tx = self.connection.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO imported_tracks(id,title) VALUES(?1,?2)",
            params![id, format!("YouTube · {id}")],
        )?;
        tx.execute("INSERT OR IGNORE INTO saved_links(id) VALUES(?1)", [&id])?;
        tx.execute("UPDATE imported_tracks SET (title,duration)=(SELECT title,duration FROM videos WHERE id=?1)
            WHERE id=?1 AND EXISTS(SELECT 1 FROM videos WHERE id=?1)", [&id])?;
        tx.execute("UPDATE saved_links SET (live_status,checked_at)=(SELECT live_status,cached_at FROM videos WHERE id=?1)
            WHERE id=?1 AND EXISTS(SELECT 1 FROM videos WHERE id=?1)", [&id])?;
        tx.execute("UPDATE video_prefs SET removed=0 WHERE video_id=?1", [&id])?;
        tx.commit()?;
        Ok(id)
    }

    /// A failed lookup leaves the link intact. Retry on the next app start or
    /// add. Refresh live/upcoming status sooner than ordinary titles.
    pub fn pending_links(&self, id: Option<&str>) -> Result<Vec<String>> {
        Ok(self
            .connection
            .prepare(
                "SELECT s.id FROM saved_links s
            WHERE (?2 IS NULL OR s.id=?2) AND NOT EXISTS(SELECT 1 FROM videos v WHERE v.id=s.id)
            AND (s.checked_at=0 OR s.live_status IN ('live','upcoming') AND s.checked_at<?1)
            ORDER BY s.rowid DESC",
            )?
            .query_map(params![now() - 3600, id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn update_link_metadata(&mut self, video: &Metadata) -> Result<()> {
        let tx = self.connection.transaction()?;
        update_saved_link(&tx, video)?;
        tx.commit()?;
        Ok(())
    }

    pub fn save_metadata(&mut self, channel_id: &str, items: &[Metadata]) -> Result<()> {
        let tx = self.connection.transaction()?;
        for video in items {
            // An exact API timestamp can refine a previous estimate. A relative
            // or day-only date from a flat channel page may fill a missing date.
            tx.execute("INSERT INTO videos(id,channel_id,title,duration,live_status,embeddable,cached_at,published_at,channel_position)
              VALUES(?1,?2,?3,?4,?5,?6,?7,COALESCE(unixepoch(?8),?9),?10)
              ON CONFLICT(id) DO UPDATE SET title=excluded.title,duration=excluded.duration,live_status=excluded.live_status,
                embeddable=excluded.embeddable,cached_at=excluded.cached_at,
                published_at=COALESCE(CASE WHEN length(?8)>10 THEN unixepoch(?8) END,
                    videos.published_at,excluded.published_at),
                channel_position=COALESCE(excluded.channel_position,videos.channel_position)",
              params![video.id,channel_id,video.title,video.duration,video.live_status,video.embeddable,now(),
                  video.upload.published_at,video.upload.approximate_timestamp,video.upload.position])?;
            tx.execute("INSERT INTO video_sources(video_id,channel_id) SELECT id,channel_id FROM videos WHERE id=?1
                ON CONFLICT(video_id) DO UPDATE SET channel_id=excluded.channel_id", [&video.id])?;
            update_saved_link(&tx, video)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Source IDs and personal removals outlive the 30-day metadata cache.
    /// Renew near expiry so frequently indexed channels stay available.
    pub fn channel_index(&self, channel_id: &str) -> Result<ChannelIndex> {
        let mut query = self.connection.prepare(
            "SELECT s.video_id, COALESCE(p.removed OR p.blocked,0),
                    v.live_status IN ('live','upcoming'),
                    v.id IS NULL OR v.cached_at < ?2 OR (v.published_at IS NULL AND v.channel_position IS NULL)
             FROM video_sources s LEFT JOIN videos v ON v.id=s.video_id
             LEFT JOIN video_prefs p ON p.video_id=s.video_id WHERE s.channel_id=?1
             UNION ALL SELECT p.video_id,2,0,0 FROM video_prefs p
             WHERE (p.removed OR p.blocked) AND NOT EXISTS
               (SELECT 1 FROM video_sources s WHERE s.video_id=p.video_id)")?;
        let rows = query.query_map(params![channel_id, now() - 25 * 86400], |r| {
            let hidden = r.get::<_, u8>(1)?;
            let state = if hidden == 2 {
                CachedVideo::HiddenWithoutSource
            } else if hidden == 1 {
                CachedVideo::Hidden
            } else if r.get::<_, Option<bool>>(2)? == Some(true) {
                CachedVideo::Broadcast
            } else if r.get::<_, bool>(3)? {
                CachedVideo::Stale
            } else {
                CachedVideo::Current
            };
            Ok((r.get(0)?, state))
        })?;
        Ok(ChannelIndex(rows.collect::<rusqlite::Result<_>>()?))
    }

    pub fn link_hidden_source(&self, channel_id: &str, id: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO video_sources(video_id,channel_id) VALUES(?1,?2)",
            [id, channel_id],
        )?;
        Ok(())
    }

    pub fn remove_metadata(&mut self, id: &str) -> Result<()> {
        let tx = self.connection.transaction()?;
        tx.execute("DELETE FROM videos WHERE id=?1", [id])?;
        tx.execute(
            "UPDATE saved_links SET live_status='none',checked_at=0 WHERE id=?1",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn indexed(&self, id: &str, error: Option<&str>) -> Result<()> {
        if let Some(error) = error {
            self.connection.execute(
                "UPDATE channels SET last_error=?2 WHERE id=?1",
                params![id, error],
            )?;
        } else {
            self.connection.execute(
                "UPDATE channels SET last_indexed=?2,last_error=NULL WHERE id=?1",
                params![id, now()],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn store() -> Store {
        Store::open(Path::new(":memory:")).unwrap()
    }
    fn video() -> Metadata {
        Metadata {
            id: "zXGb3k-A1Vo".into(),
            title: "Indexprobe".into(),
            upload: ChannelUpload::default(),
            duration: 120,
            live_status: "none".into(),
            embeddable: true,
        }
    }
    fn manual_playlist(s: &Store) {
        s.connection.execute(
            "INSERT INTO playlists(id,name,kind) VALUES('my-selection','Meine Auswahl','manual')",
            [],
        ).unwrap();
    }
    #[test]
    fn existing_library_gains_channel_stars_sorting_and_upload_dates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let mut store = Store::open(&path).unwrap();
        let id = store.channels().unwrap()[0].id.clone();
        let mut track = video();
        store
            .save_metadata(&id, std::slice::from_ref(&track))
            .unwrap();
        store
            .connection
            .execute_batch(
                "ALTER TABLE channels DROP COLUMN favorite;
            ALTER TABLE videos DROP COLUMN published_at;
            ALTER TABLE videos DROP COLUMN channel_position;",
            )
            .unwrap();
        drop(store);

        let mut store = Store::open(&path).unwrap();
        let library = store.library(false, dir.path()).unwrap();
        assert!(library.channels.iter().all(|channel| !channel.favorite));
        assert_eq!(
            library.settings.channel_video_sort,
            ChannelVideoSort::Newest
        );
        assert_eq!(library.videos[0].published_at, None);
        assert_eq!(library.videos[0].channel_position, None);
        let star = || Mutation::ToggleChannelFavorite { id: id.clone() };
        store.apply(star()).unwrap();
        store
            .save_settings(&Settings {
                channel_video_sort: ChannelVideoSort::Name,
                ..library.settings
            })
            .unwrap();
        track.upload.approximate_timestamp = Some(100);
        track.upload.position = Some(3);
        store
            .save_metadata(&id, std::slice::from_ref(&track))
            .unwrap();
        assert_eq!(
            store.library(false, dir.path()).unwrap().videos[0].published_at,
            Some(100)
        );
        track.upload.published_at = Some("1970-01-01T01:10:00+01:00".into());
        store
            .save_metadata(&id, std::slice::from_ref(&track))
            .unwrap();
        track.upload.published_at = None;
        track.upload.approximate_timestamp = Some(150);
        track.upload.position = None;
        store
            .save_metadata(&id, std::slice::from_ref(&track))
            .unwrap();
        track.upload.published_at = Some("1970-01-01".into());
        track.upload.approximate_timestamp = None;
        store.save_metadata(&id, &[track]).unwrap();
        drop(store);

        let mut reopened = Store::open(&path).unwrap();
        let library = reopened.library(false, dir.path()).unwrap();
        assert_eq!(library.settings.channel_video_sort, ChannelVideoSort::Name);
        assert!(
            library
                .channels
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .favorite
        );
        assert_eq!(library.videos[0].published_at, Some(600));
        assert_eq!(library.videos[0].channel_position, Some(3));
        assert!(!library.videos[0].favorite);
        reopened.apply(star()).unwrap();
        assert!(
            reopened
                .channels()
                .unwrap()
                .iter()
                .all(|channel| !channel.favorite)
        );
    }

    #[test]
    fn standalone_links_survive_restart_and_deduplicate_without_a_subscription() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let mut s = Store::open(&path).unwrap();
        s.connection.execute("DELETE FROM channels", []).unwrap();
        s.apply(Mutation::ToggleFavorite {
            video_id: "dfzI0gIM5GE".into(),
        })
        .unwrap();
        assert!(s.save_link("https://youtube.com/@LofiGirl").is_err());
        let id = s
            .save_link("https://www.youtube.com/watch?v=zXGb3k-A1Vo&list=mix")
            .unwrap();
        s.apply(Mutation::RemoveVideo {
            video_id: id.clone(),
        })
        .unwrap();
        assert_eq!(
            s.save_link("https://youtu.be/zXGb3k-A1Vo?si=abc").unwrap(),
            id
        );
        assert_eq!(s.pending_links(None).unwrap(), vec![id.clone()]);
        let mut live = video();
        live.live_status = "live".into();
        s.update_link_metadata(&live).unwrap();
        s.apply(Mutation::SavePosition {
            video_id: id.clone(),
            seconds: 35.,
        })
        .unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        let lib = s.library(false, dir.path()).unwrap();
        let singles = crate::domain::select_videos(
            &lib,
            &crate::domain::Selection {
                saved_links_only: true,
                ..Default::default()
            },
        );
        assert!(lib.channels.is_empty() && lib.playlists.is_empty());
        assert_eq!(singles.len(), 1);
        assert_eq!(singles[0].id, id);
        assert_eq!(singles[0].title, live.title);
        assert_eq!(singles[0].live_status, "live");
        assert!(!singles[0].favorite && !singles[0].removed);
        assert_eq!(singles[0].position, 0.);
        assert!(s.pending_links(None).unwrap().is_empty());
    }

    #[test]
    fn saved_channel_video_keeps_metadata_and_playlist_when_channel_is_removed() {
        let mut s = store();
        let channel = s.channels().unwrap()[0].id.clone();
        let mut meta = video();
        s.save_metadata(&channel, std::slice::from_ref(&meta))
            .unwrap();
        s.save_link(&meta.id).unwrap();
        manual_playlist(&s);
        s.apply(Mutation::PlaylistItem {
            playlist_id: "my-selection".into(),
            video_id: meta.id.clone(),
            action: "add".into(),
        })
        .unwrap();
        meta.title = "Neuer Titel".into();
        s.save_metadata(&channel, std::slice::from_ref(&meta))
            .unwrap();
        assert!(s.pending_links(None).unwrap().is_empty());
        assert_eq!(s.library(false, Path::new(".")).unwrap().videos.len(), 1);
        s.apply(Mutation::RemoveChannel { id: channel }).unwrap();
        let lib = s.library(false, Path::new(".")).unwrap();
        assert!(lib.saved_links.contains(&meta.id));
        assert_eq!(lib.videos[0].channel_id, None);
        assert_eq!(lib.videos[0].title, meta.title);
        assert_eq!(lib.videos[0].duration, meta.duration);
        assert_eq!(s.entries("my-selection").unwrap(), [meta.id]);
    }
    #[test]
    fn bootstrap_is_idempotent_and_has_no_fake_videos() {
        let mut s = store();
        s.seed().unwrap();
        let l = s.library(false, Path::new(".")).unwrap();
        assert_eq!(
            (
                l.channels.len(),
                l.categories.len(),
                l.playlists.len(),
                l.videos.len()
            ),
            (22, 8, 0, 0)
        );
        assert!(
            !l.channels
                .iter()
                .find(|c| c.url.ends_with("/@claude"))
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn direct_link_favorite_survives_reopen_without_a_channel_or_playlist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let mut s = Store::open(&path).unwrap();
        let channel_count = s.channels().unwrap().len();
        s.apply(Mutation::ToggleFavorite {
            video_id: video().id,
        })
        .unwrap();
        drop(s);

        let mut s = Store::open(&path).unwrap();
        let library = s.library(false, dir.path()).unwrap();
        let favorites = crate::domain::favorite_videos(&library);
        assert_eq!(favorites.len(), 1);
        assert_eq!(favorites[0].id, video().id);
        assert_eq!(favorites[0].title, format!("YouTube · {}", video().id));
        assert_eq!(favorites[0].channel_id, None);
        assert!(crate::domain::can_play(&favorites[0]));
        assert_eq!(library.channels.len(), channel_count);
        assert!(library.playlists.is_empty());
        s.apply(Mutation::ToggleFavorite {
            video_id: video().id,
        })
        .unwrap();
        drop(s);

        let s = Store::open(&path).unwrap();
        let library = s.library(false, dir.path()).unwrap();
        assert!(crate::domain::favorite_videos(&library).is_empty());
        assert_eq!(library.videos.len(), 1);
        assert!(!library.videos[0].favorite);
        assert_eq!(library.channels.len(), channel_count);
        assert!(library.playlists.is_empty());
    }

    #[test]
    fn favorite_toggle_preserves_metadata_and_hidden_preferences() {
        let mut s = store();
        s.save_metadata("seed-3", &[video()]).unwrap();
        s.connection
            .execute(
                "INSERT INTO imported_tracks(id,title,duration,category_id)
                VALUES('bcmTHIqefMk','Mein importierter Titel',88,'deep-space')",
                [],
            )
            .unwrap();
        for id in ["zXGb3k-A1Vo", "bcmTHIqefMk"] {
            s.apply(Mutation::SetVideoCategory {
                video_id: id.into(),
                category_id: Some("deep-space".into()),
            })
            .unwrap();
            s.apply(Mutation::RemoveVideo {
                video_id: id.into(),
            })
            .unwrap();
            s.apply(Mutation::ToggleBlock {
                video_id: id.into(),
            })
            .unwrap();
            s.apply(Mutation::SavePosition {
                video_id: id.into(),
                seconds: 42.,
            })
            .unwrap();
        }
        let before = s.library(false, Path::new(".")).unwrap();
        for video in &before.videos {
            s.apply(Mutation::ToggleFavorite {
                video_id: video.id.clone(),
            })
            .unwrap();
        }
        let after = s.library(false, Path::new(".")).unwrap();
        assert!(crate::domain::favorite_videos(&after).is_empty());
        for mut video in after.videos {
            assert!(video.favorite && video.removed && video.blocked);
            video.favorite = false;
            let original = before.videos.iter().find(|v| v.id == video.id).unwrap();
            assert_eq!(
                serde_json::to_value(&video).unwrap(),
                serde_json::to_value(original).unwrap()
            );
        }
        let imported: u64 = s
            .connection
            .query_row("SELECT COUNT(*) FROM imported_tracks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(imported, 1);

        // A legacy preference may outlive expiring channel metadata. Turning
        // it off must not add an otherwise absent title to the library.
        s.connection
            .execute(
                "INSERT INTO video_prefs(video_id,favorite) VALUES('tRsQsTMvPNg',1)",
                [],
            )
            .unwrap();
        s.apply(Mutation::ToggleFavorite {
            video_id: "tRsQsTMvPNg".into(),
        })
        .unwrap();
        assert_eq!(s.library(false, Path::new(".")).unwrap().videos.len(), 2);
        assert!(
            s.apply(Mutation::ToggleFavorite {
                video_id: "invalid".into(),
            })
            .is_err()
        );
    }

    #[test]
    fn refreshed_metadata_preserves_personal_choices_and_expiry_keeps_playlist_links() {
        let mut s = store();
        manual_playlist(&s);
        s.save_metadata("seed-3", &[video()]).unwrap();
        s.apply(Mutation::ToggleFavorite {
            video_id: video().id,
        })
        .unwrap();
        s.apply(Mutation::SetVideoCategory {
            video_id: video().id,
            category_id: Some("deep-space".into()),
        })
        .unwrap();
        s.apply(Mutation::PlaylistItem {
            playlist_id: "my-selection".into(),
            video_id: video().id,
            action: "add".into(),
        })
        .unwrap();
        s.save_metadata("seed-3", &[video()]).unwrap();
        let l = s.library(false, Path::new(".")).unwrap();
        assert!(l.videos[0].favorite);
        assert_eq!(l.videos[0].category_id.as_deref(), Some("deep-space"));
        s.connection
            .execute("UPDATE videos SET cached_at=1", [])
            .unwrap();
        s.purge_expired().unwrap();
        assert_eq!(s.entries("my-selection").unwrap(), vec![video().id]);
        assert_eq!(
            s.connection
                .query_row("SELECT favorite FROM video_prefs", [], |r| r
                    .get::<_, bool>(0))
                .unwrap(),
            true
        );
    }
    #[test]
    fn manual_order_and_removal_survive_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let mut s = Store::open(&path).unwrap();
        manual_playlist(&s);
        for id in ["zXGb3k-A1Vo", "bcmTHIqefMk"] {
            s.apply(Mutation::PlaylistItem {
                playlist_id: "my-selection".into(),
                video_id: id.into(),
                action: "add".into(),
            })
            .unwrap();
        }
        s.apply(Mutation::PlaylistItem {
            playlist_id: "my-selection".into(),
            video_id: "zXGb3k-A1Vo".into(),
            action: "down".into(),
        })
        .unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(
            s.entries("my-selection").unwrap(),
            vec!["bcmTHIqefMk", "zXGb3k-A1Vo"]
        );
    }
    #[test]
    fn category_removal_cannot_widen_existing_smart_playlists() {
        let mut s = store();
        assert!(
            s.apply(Mutation::DeleteCategory {
                id: "cyberpunk-coding".into()
            })
            .is_err()
        );
    }
    #[test]
    fn nonfinite_positions_are_rejected() {
        assert!(
            store()
                .apply(Mutation::SavePosition {
                    video_id: video().id,
                    seconds: f64::NAN
                })
                .is_err()
        );
    }

    #[test]
    fn removing_a_track_survives_refresh_expiry_and_reopen_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let mut s = Store::open(&path).unwrap();
        manual_playlist(&s);
        s.save_metadata("seed-3", &[video()]).unwrap();
        s.apply(Mutation::PlaylistItem {
            playlist_id: "my-selection".into(),
            video_id: video().id,
            action: "add".into(),
        })
        .unwrap();
        s.apply(Mutation::ToggleFavorite {
            video_id: video().id,
        })
        .unwrap();
        s.apply(Mutation::RemoveVideo {
            video_id: video().id,
        })
        .unwrap();
        s.apply(Mutation::RemoveVideo {
            video_id: video().id,
        })
        .unwrap();
        s.save_metadata("seed-3", &[video()]).unwrap();
        assert!(s.library(false, dir.path()).unwrap().videos[0].removed);
        assert_eq!(
            s.channels()
                .unwrap()
                .iter()
                .find(|c| c.id == "seed-3")
                .unwrap()
                .video_count,
            0
        );
        s.connection
            .execute("UPDATE videos SET cached_at=1", [])
            .unwrap();
        s.purge_expired().unwrap();
        drop(s);

        let mut s = Store::open(&path).unwrap();
        s.save_metadata("seed-3", &[video()]).unwrap();
        let restored_metadata = s.library(false, dir.path()).unwrap();
        assert!(restored_metadata.videos[0].removed);
        assert!(restored_metadata.videos[0].favorite);
        assert_eq!(s.entries("my-selection").unwrap(), vec![video().id]);
        s.apply(Mutation::RestoreVideo {
            video_id: video().id,
        })
        .unwrap();
        assert!(!s.library(false, dir.path()).unwrap().videos[0].removed);
        assert_eq!(
            s.channels()
                .unwrap()
                .iter()
                .find(|c| c.id == "seed-3")
                .unwrap()
                .video_count,
            1
        );
    }

    #[test]
    fn channel_removal_cleans_live_and_expired_playlist_references_transactionally() {
        let mut s = store();
        manual_playlist(&s);
        let first = video();
        let mut expired = video();
        expired.id = "bcmTHIqefMk".into();
        let mut other = video();
        other.id = "xHiee5gcwZ0".into();
        s.save_metadata("seed-3", &[first.clone(), expired.clone()])
            .unwrap();
        s.save_metadata("seed-1", &[other.clone()]).unwrap();
        for item in [&first, &expired, &other] {
            s.apply(Mutation::PlaylistItem {
                playlist_id: "my-selection".into(),
                video_id: item.id.clone(),
                action: "add".into(),
            })
            .unwrap();
        }
        s.connection
            .execute(
                "INSERT INTO playlists(id,name,kind) VALUES('custom-smart','My radio','smart')",
                [],
            )
            .unwrap();
        s.apply(Mutation::PlaylistItem {
            playlist_id: "custom-smart".into(),
            video_id: expired.id.clone(),
            action: "remove".into(),
        })
        .unwrap();
        s.apply(Mutation::RemoveVideo {
            video_id: first.id.clone(),
        })
        .unwrap();
        s.connection
            .execute("UPDATE videos SET cached_at=1 WHERE id=?1", [&expired.id])
            .unwrap();
        s.purge_expired().unwrap();
        s.apply(Mutation::RemoveChannel {
            id: "seed-3".into(),
        })
        .unwrap();
        let l = s.library(false, Path::new(".")).unwrap();
        assert_eq!(l.videos.len(), 1);
        assert_eq!(l.videos[0].id, other.id);
        assert_eq!(s.entries("my-selection").unwrap(), vec![other.id]);
        assert!(
            l.playlists
                .iter()
                .find(|p| p.id == "custom-smart")
                .unwrap()
                .excluded
                .is_empty()
        );
        assert_eq!(
            s.connection
                .query_row(
                    "SELECT count(*) FROM video_sources WHERE channel_id='seed-3'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert!(
            s.connection
                .query_row(
                    "SELECT removed FROM video_prefs WHERE video_id=?1",
                    [&first.id],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
        );
        // An index result that raced source deletion fails its foreign key check
        // and cannot resurrect a removed channel or leave a partial batch behind.
        assert!(s.save_metadata("seed-3", &[first]).is_err());
        assert_eq!(s.library(false, Path::new(".")).unwrap().videos.len(), 1);
    }

    #[test]
    fn legacy_migration_preserves_customized_playlists_and_existing_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let mut s = Store::open(&path).unwrap();
        let seed: Seed =
            serde_json::from_str(include_str!("../kanaele-und-kategorien.json")).unwrap();
        for category in &seed.categories {
            s.connection
                .execute(
                    "INSERT INTO playlists(id,name,kind,category_id) VALUES(?1,?2,'smart',?3)",
                    params![format!("smart-{}", category.id), category.name, category.id],
                )
                .unwrap();
        }
        manual_playlist(&s);
        s.connection
            .execute(
                "UPDATE playlists SET name='My Cyber Mix' WHERE id='smart-cyberpunk-coding'",
                [],
            )
            .unwrap();
        s.apply(Mutation::PlaylistItem {
            playlist_id: "smart-deep-space".into(),
            video_id: video().id,
            action: "remove".into(),
        })
        .unwrap();
        s.save_metadata("seed-3", &[video()]).unwrap();
        s.apply(Mutation::ToggleFavorite {
            video_id: video().id,
        })
        .unwrap();
        s.connection
            .execute_batch(
                "DELETE FROM settings WHERE key='library_separation_v1';
            ALTER TABLE video_prefs DROP COLUMN removed;
            DELETE FROM video_sources;",
            )
            .unwrap();
        drop(s);

        let s = Store::open(&path).unwrap();
        let l = s.library(false, dir.path()).unwrap();
        assert_eq!(l.playlists.len(), 3);
        assert!(l.playlists.iter().any(|p| p.name == "My Cyber Mix"));
        assert_eq!(
            l.playlists
                .iter()
                .find(|p| p.id == "smart-deep-space")
                .unwrap()
                .excluded,
            vec![video().id]
        );
        assert!(l.videos[0].favorite);
        assert!(!l.videos[0].removed);
        assert_eq!(
            s.connection
                .query_row(
                    "SELECT channel_id FROM video_sources WHERE video_id=?1",
                    [video().id],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "seed-3"
        );
        // The default cleanup is one-time, never a startup rule that could later
        // erase a deliberately recreated smart playlist with the same identity.
        s.connection.execute("INSERT INTO playlists(id,name,kind,category_id) VALUES('smart-cozy-lofi','Cozy Lo-fi','smart','cozy-lofi')", []).unwrap();
        drop(s);
        assert_eq!(
            Store::open(&path)
                .unwrap()
                .library(false, dir.path())
                .unwrap()
                .playlists
                .len(),
            4
        );
    }

    #[test]
    fn library_locations_and_filters_survive_reopening_independently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let s = Store::open(&path).unwrap();
        let mut nav = s.navigation().unwrap();
        assert_eq!(nav.current, LibraryView::Channels);
        let channels = LibraryMark {
            index: 8,
            top_id: Some("seed-4".into()),
            inset: 18.5,
            ..Default::default()
        };
        assert!(nav.remember(channels.clone()));
        nav.current = LibraryView::Channel("seed-3".into());
        let mark = LibraryMark {
            search: "night".into(),
            hidden: true,
            top_id: Some(video().id),
            index: 21,
            inset: 5.,
        };
        assert!(nav.remember(mark.clone()));
        assert!(!nav.remember(mark.clone()));
        s.save_navigation(&nav).unwrap();
        drop(s);
        let mut s = Store::open(&path).unwrap();
        let mut restored = s.navigation().unwrap();
        assert_eq!(restored.current, nav.current);
        assert_eq!(restored.mark(), Some(&mark));
        restored.current = LibraryView::Radio;
        assert!(restored.mark().is_none());
        s.apply(Mutation::RemoveChannel {
            id: "seed-3".into(),
        })
        .unwrap();
        assert!(restored.prune(&s.channels().unwrap()));
        restored.current = nav.current;
        assert!(restored.mark().is_none());
        restored.current = LibraryView::Channels;
        assert_eq!(restored.mark(), Some(&channels));
    }

    #[test]
    fn incremental_index_distinguishes_expired_live_and_removed_identities() {
        let mut s = store();
        let mut v = video();
        v.upload.position = Some(2);
        let id = v.id.clone();
        let classify = |db: &Store| db.channel_index("seed-3").unwrap().classify(&id, false);
        assert_eq!(classify(&s), IndexChange::New);
        s.save_metadata("seed-3", &[v.clone()]).unwrap();
        assert_eq!(classify(&s), IndexChange::Skip);
        assert_eq!(
            s.channel_index("seed-3").unwrap().classify(&id, true),
            IndexChange::Refresh
        );
        v.live_status = "live".into();
        s.save_metadata("seed-3", &[v]).unwrap();
        assert_eq!(classify(&s), IndexChange::Refresh);
        s.connection
            .execute("UPDATE videos SET cached_at=0", [])
            .unwrap();
        s.purge_expired().unwrap();
        assert_eq!(classify(&s), IndexChange::Refresh);
        s.apply(Mutation::RemoveVideo {
            video_id: id.clone(),
        })
        .unwrap();
        assert_eq!(classify(&s), IndexChange::Skip);
        let l = s.library(false, Path::new(".")).unwrap();
        assert_eq!(l.videos.len(), 1);
        assert!(l.videos[0].removed);
        s.apply(Mutation::RestoreVideo {
            video_id: id.clone(),
        })
        .unwrap();
        assert!(!s.library(false, Path::new(".")).unwrap().videos[0].removed);
        assert_eq!(classify(&s), IndexChange::Refresh);
    }

    #[test]
    fn new_settings_default_without_losing_legacy_choices() {
        let settings: Settings = serde_json::from_str(
            r#"{"volume":21,"theme":"light","index_backend":"api","always_on_top":true}"#,
        )
        .unwrap();
        assert_eq!(settings.volume, 21);
        assert_eq!(settings.theme, "light");
        assert_eq!(settings.index_backend, "api");
        assert!(settings.always_on_top && settings.compact);
        assert!(!settings.video_visible);
        let s = store();
        s.save_settings(&Settings {
            compact: false,
            video_visible: false,
            ..settings
        })
        .unwrap();
        assert!(!s.settings().unwrap().compact);
        assert!(!s.settings().unwrap().video_visible);
        assert_eq!(s.settings().unwrap().volume, 21);
    }

    #[test]
    fn removal_validates_ids_and_can_remember_a_recently_expired_track() {
        let mut s = store();
        assert!(
            s.apply(Mutation::RemoveVideo {
                video_id: "invalid".into()
            })
            .is_err()
        );
        assert!(
            s.apply(Mutation::RestoreVideo {
                video_id: "invalid".into()
            })
            .is_err()
        );
        // A stale frontend may still show a track whose metadata just expired.
        // Remember that choice without inventing metadata or creating a playlist.
        s.apply(Mutation::RemoveVideo {
            video_id: video().id,
        })
        .unwrap();
        s.save_metadata("seed-3", &[video()]).unwrap();
        let l = s.library(false, Path::new(".")).unwrap();
        assert!(l.videos[0].removed);
        assert!(l.playlists.is_empty());
    }
}
