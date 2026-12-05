use serde::{Deserialize, Serialize};

pub(crate) fn count_label(count: u64, noun: &str) -> String {
    let suffix = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{suffix}")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub url: String,
    pub category_id: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub favorite: bool,
    pub yt_id: Option<String>,
    pub uploads_id: Option<String>,
    pub last_indexed: Option<i64>,
    pub last_error: Option<String>,
    pub video_count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Video {
    pub id: String,
    /// Imported playlist titles can exist independently of channel subscriptions.
    pub channel_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub published_at: Option<i64>,
    #[serde(default)]
    pub channel_position: Option<u32>,
    pub duration: u64,
    pub live_status: String,
    pub embeddable: bool,
    pub category_id: Option<String>,
    pub own_category_id: Option<String>,
    pub favorite: bool,
    pub blocked: bool,
    #[serde(default)]
    pub removed: bool,
    pub position: f64,
    pub last_played: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub category_id: Option<String>,
    pub items: Vec<String>,
    pub excluded: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelVideoSort {
    Name,
    NameDescending,
    #[default]
    Newest,
    Oldest,
}

impl ChannelVideoSort {
    pub fn next(self) -> Self {
        match self {
            Self::Newest => Self::Oldest,
            Self::Oldest => Self::Name,
            Self::Name => Self::NameDescending,
            Self::NameDescending => Self::Newest,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryView {
    #[default]
    Channels,
    Singles,
    Radio,
    Channel(String),
}

impl LibraryView {
    pub fn channel(&self) -> Option<&str> {
        match self {
            Self::Channel(id) => Some(id),
            _ => None,
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Channels => "@channels",
            Self::Singles => "@singles",
            Self::Radio => "@radio",
            Self::Channel(id) => id,
        }
    }

    pub fn placeholder(&self) -> &'static str {
        match self {
            Self::Channel(_) => "Search this channel",
            Self::Channels => "Search tracks and channels",
            Self::Singles => "Search individual videos",
            Self::Radio => "Search radio stations",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryMark {
    pub search: String,
    pub hidden: bool,
    pub top_id: Option<String>,
    pub index: usize,
    pub inset: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryNavigation {
    pub current: LibraryView,
    lists: std::collections::BTreeMap<String, LibraryMark>,
}

impl LibraryNavigation {
    pub fn mark(&self) -> Option<&LibraryMark> {
        self.lists.get(self.current.key())
    }

    pub fn remember(&mut self, mark: LibraryMark) -> bool {
        let key = self.current.key();
        if mark == LibraryMark::default() {
            return self.lists.remove(key).is_some();
        }
        if self.lists.get(key) == Some(&mark) {
            return false;
        }
        self.lists.insert(key.to_owned(), mark);
        true
    }

    pub fn prune(&mut self, channels: &[Channel]) -> bool {
        let previous = self.lists.len();
        self.lists
            .retain(|key, _| key.starts_with('@') || channels.iter().any(|c| &c.id == key));
        previous != self.lists.len()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub channel_video_sort: ChannelVideoSort,
    pub index_backend: String,
    pub max_videos: u32,
    pub include_live: bool,
    pub volume: u8,
    pub shuffle: bool,
    pub always_on_top: bool,
    pub theme: String,
    pub compact: bool,
    pub video_visible: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            channel_video_sort: ChannelVideoSort::default(),
            index_backend: "yt_dlp".into(),
            max_videos: 200,
            include_live: true,
            volume: 65,
            shuffle: false,
            always_on_top: false,
            theme: "auto".into(),
            compact: true,
            video_visible: false,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Library {
    pub saved_links: std::collections::HashSet<String>,
    pub categories: Vec<Category>,
    pub channels: Vec<Channel>,
    pub videos: Vec<Video>,
    pub playlists: Vec<Playlist>,
    pub settings: Settings,
    pub key_configured: bool,
    pub data_directory: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct IndexProgress {
    pub running: bool,
    pub cancelled: bool,
    pub channel: String,
    pub finished_channels: usize,
    pub total_channels: usize,
    pub checked_videos: usize,
    pub saved_videos: usize,
    pub errors: Vec<String>,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Mutation {
    AddChannel {
        url: String,
        category_id: Option<String>,
    },
    UpdateChannel {
        id: String,
        category_id: Option<String>,
        enabled: bool,
    },
    RemoveChannel {
        id: String,
    },
    ToggleChannelFavorite {
        id: String,
    },
    SaveCategory {
        id: Option<String>,
        name: String,
    },
    DeleteCategory {
        id: String,
    },
    SavePlaylist {
        id: Option<String>,
        name: String,
        kind: String,
        category_id: Option<String>,
    },
    DeletePlaylist {
        id: String,
    },
    PlaylistItem {
        playlist_id: String,
        video_id: String,
        action: String,
    },
    SetVideoCategory {
        video_id: String,
        category_id: Option<String>,
    },
    ToggleFavorite {
        video_id: String,
    },
    ToggleBlock {
        video_id: String,
    },
    RemoveVideo {
        video_id: String,
    },
    RestoreVideo {
        video_id: String,
    },
    SavePosition {
        video_id: String,
        seconds: f64,
    },
}

#[derive(Clone, Debug)]
pub struct Metadata {
    pub id: String,
    pub title: String,
    pub duration: u64,
    pub live_status: String,
    pub embeddable: bool,
    pub upload: ChannelUpload,
}

#[derive(Clone, Debug, Default)]
pub struct ChannelUpload {
    /// RFC 3339 from the Data API or a channel listing's ISO calendar date.
    /// SQLite normalizes timestamps with offsets to UTC on write.
    pub published_at: Option<String>,
    /// YouTube channel pages often provide only a relative publication date.
    pub approximate_timestamp: Option<i64>,
    /// One-based source order breaks ties between equally dated uploads.
    pub position: Option<u32>,
}
