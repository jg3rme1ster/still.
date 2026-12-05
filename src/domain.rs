//! Shared library filtering; browsing never changes an already captured queue.
use crate::model::{Channel, ChannelVideoSort, Library, Video};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub struct Selection {
    pub category_id: Option<String>,
    pub channel_id: Option<String>,
    pub channel_sort: ChannelVideoSort,
    pub saved_links_only: bool,
    pub playlist_id: Option<String>,
    pub search: String,
    pub favorites: bool,
    pub show_hidden: bool,
    pub live_only: bool,
    pub exclude_live: bool,
}

/// Native playback is not restricted by YouTube's iframe embedding flag.
pub fn can_play(video: &Video) -> bool {
    !video.removed && !video.blocked && video.live_status != "upcoming"
}

pub fn select_videos(library: &Library, selection: &Selection) -> Vec<Video> {
    let channels: HashMap<_, _> = library
        .channels
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str()))
        .collect();
    let playlist = library
        .playlists
        .iter()
        .find(|p| Some(&p.id) == selection.playlist_id.as_ref());
    if selection.playlist_id.is_some() && playlist.is_none() {
        return Vec::new();
    }
    let order: HashMap<_, _> = playlist
        .map(|p| {
            p.items
                .iter()
                .enumerate()
                .map(|(i, id)| (id.as_str(), i))
                .collect()
        })
        .unwrap_or_default();
    let search = selection.search.trim().to_lowercase();
    let mut videos: Vec<_> = library
        .videos
        .iter()
        .filter(|video| {
            if video
                .channel_id
                .as_deref()
                .is_some_and(|id| !channels.contains_key(id))
            {
                return false;
            }
            if !selection.show_hidden && (video.blocked || video.removed)
                || selection.live_only && video.live_status != "live"
                || selection.exclude_live && video.live_status == "live"
                || selection.saved_links_only && !library.saved_links.contains(&video.id)
                || selection.channel_id.is_some() && selection.channel_id != video.channel_id
                || selection.favorites && !video.favorite
            {
                return false;
            }
            if let Some(playlist) = playlist {
                if playlist.kind == "manual" && !order.contains_key(video.id.as_str()) {
                    return false;
                }
                if playlist.kind == "smart"
                    && (playlist.excluded.contains(&video.id)
                        || playlist.category_id.is_some()
                            && playlist.category_id != video.category_id)
                {
                    return false;
                }
            } else if selection.category_id.is_some() && selection.category_id != video.category_id
            {
                return false;
            }
            search.is_empty()
                || video.title.to_lowercase().contains(&search)
                || selection.channel_id.is_none()
                    && video
                        .channel_id
                        .as_deref()
                        .and_then(|id| channels.get(id))
                        .is_some_and(|name| name.to_lowercase().contains(&search))
        })
        .cloned()
        .collect();
    if playlist.is_some_and(|p| p.kind == "manual") {
        videos.sort_by_key(|video| order[video.id.as_str()]);
    } else if playlist.is_none() && selection.channel_id.is_some() {
        match selection.channel_sort {
            ChannelVideoSort::Name | ChannelVideoSort::NameDescending => {
                videos.sort_by_cached_key(|video| (video.title.to_lowercase(), video.id.clone()));
                if selection.channel_sort == ChannelVideoSort::NameDescending {
                    videos.reverse();
                }
            }
            ChannelVideoSort::Newest => videos.sort_by_cached_key(|video| {
                (
                    Reverse(video.published_at),
                    video.channel_position.unwrap_or(u32::MAX),
                    video.title.to_lowercase(),
                    video.id.clone(),
                )
            }),
            ChannelVideoSort::Oldest => videos.sort_by_cached_key(|video| {
                // Unknown dates stay last in both directions. On YouTube a
                // higher position within the same upload date means an older entry.
                (
                    video.published_at.is_none(),
                    video.published_at,
                    Reverse(video.channel_position),
                    video.title.to_lowercase(),
                    video.id.clone(),
                )
            }),
        }
    }
    videos
}

/// Browsing shows only channels with playable titles. Recompute their counts
/// from this snapshot; stored index totals can include hidden or upcoming items.
pub fn library_channels(library: &Library, search: &str) -> Vec<Channel> {
    let needle = search.trim().to_lowercase();
    let mut counts = HashMap::<&str, (u64, bool)>::new();
    for video in library.videos.iter().filter(|video| can_play(video)) {
        if let Some(id) = video.channel_id.as_deref() {
            let (count, matched_title) = counts.entry(id).or_default();
            *count += 1;
            if !needle.is_empty() && !*matched_title {
                *matched_title = video.title.to_lowercase().contains(&needle);
            }
        }
    }
    let mut channels: Vec<_> = library
        .channels
        .iter()
        .filter_map(|channel| {
            let (count, matched_title) = counts.get(channel.id.as_str()).copied()?;
            if !needle.is_empty()
                && !matched_title
                && !channel.name.to_lowercase().contains(&needle)
                && !channel.url.to_lowercase().contains(&needle)
            {
                return None;
            }
            let mut channel = channel.clone();
            channel.video_count = count;
            Some(channel)
        })
        .collect();
    sort_channels(&mut channels);
    channels
}

pub fn sort_channels(channels: &mut [Channel]) {
    channels.sort_by_cached_key(|channel| {
        (
            !channel.favorite,
            channel.name.to_lowercase(),
            channel.id.clone(),
        )
    });
}

/// Favorites are a derived playlist, so removing its last active title removes
/// the list from the UI without creating or deleting any persisted playlist.
pub fn favorite_videos(library: &Library) -> Vec<Video> {
    select_videos(
        library,
        &Selection {
            favorites: true,
            ..Default::default()
        },
    )
    .into_iter()
    .filter(can_play)
    .collect()
}

pub fn resolve_queue(
    library: &Library,
    ids: &[String],
    failures: &HashSet<String>,
    direct_video: Option<&Video>,
) -> Vec<Video> {
    let mut videos: HashMap<&str, &Video> =
        library.videos.iter().map(|v| (v.id.as_str(), v)).collect();
    if let Some(video) = direct_video.filter(|v| v.channel_id.is_none()) {
        // An indexed/imported removal takes priority over a stale direct link.
        videos.entry(video.id.as_str()).or_insert(video);
    }
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|id| seen.insert(id.as_str()))
        .filter_map(|id| videos.get(id.as_str()))
        .filter(|video| can_play(video) && !failures.contains(&video.id))
        .map(|video| (*video).clone())
        .collect()
}

/// Playback wraps at the end of the captured selection. Show one such pass,
/// starting after the current track and leaving that track in the player.
pub fn upcoming_tracks(mut tracks: Vec<Video>, current: Option<&str>) -> Vec<Video> {
    if let Some(index) = tracks.iter().position(|v| Some(v.id.as_str()) == current) {
        tracks.rotate_left(index + 1);
        tracks.pop();
    }
    tracks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Playlist, store::Store};
    use std::path::Path;

    fn video(id: &str) -> Video {
        Video {
            id: id.into(),
            channel_id: None,
            title: "Import".into(),
            published_at: None,
            channel_position: None,
            duration: 0,
            live_status: "none".into(),
            embeddable: false,
            category_id: None,
            own_category_id: None,
            favorite: false,
            blocked: false,
            removed: false,
            position: 0.0,
            last_played: 0,
        }
    }

    #[test]
    fn library_channels_omit_empty_and_unplayable_channels_and_recount_visible_titles() {
        let mut library = Store::open(Path::new(":memory:"))
            .unwrap()
            .library(false, Path::new("."))
            .unwrap();
        library.channels.truncate(3);
        let ids: Vec<_> = library.channels.iter().map(|c| c.id.clone()).collect();
        library.channels[0].name = "zebra".into();
        library.channels[1].name = "Alpha".into();
        library.channels[1].enabled = false;
        library.channels[2].name = "Empty".into();
        for channel in &mut library.channels {
            channel.video_count = 999;
        }
        library.videos = vec![
            Video {
                channel_id: Some(ids[0].clone()),
                ..video("zXGb3k-A1Vo")
            },
            Video {
                channel_id: Some(ids[0].clone()),
                live_status: "live".into(),
                ..video("3uCqB75sO6M")
            },
            Video {
                channel_id: Some(ids[1].clone()),
                ..video("E9D-BiX6a-4")
            },
            Video {
                channel_id: Some(ids[0].clone()),
                blocked: true,
                ..video("dfzI0gIM5GE")
            },
            Video {
                channel_id: Some(ids[2].clone()),
                removed: true,
                ..video("xHiee5gcwZ0")
            },
            Video {
                channel_id: Some(ids[2].clone()),
                live_status: "upcoming".into(),
                ..video("bcmTHIqefMk")
            },
            Video {
                channel_id: Some("deleted-channel".into()),
                ..video("aahALIN-KsU")
            },
            video("tRsQsTMvPNg"),
        ];
        let channels = library_channels(&library, "");
        assert_eq!(
            channels
                .iter()
                .map(|channel| (channel.name.as_str(), channel.video_count))
                .collect::<Vec<_>>(),
            vec![("Alpha", 1), ("zebra", 2)]
        );
        assert!(!channels[0].enabled);
        assert_eq!(library.channels[0].video_count, 999);
        library.channels[0].favorite = true;
        library.channels[2].favorite = true;
        let pinned = library_channels(&library, "");
        assert_eq!(pinned.len(), 2);
        assert_eq!(pinned[0].id, ids[0]);
        assert_eq!(pinned[1].id, ids[1]);
        library.videos[0].title = "Night Drive".into();
        assert_eq!(library_channels(&library, "DRIVE")[0].id, ids[0]);
        assert_eq!(library_channels(&library, "alp")[0].id, ids[1]);
        assert!(library_channels(&library, "Empty").is_empty());
        library.videos.clear();
        assert!(library_channels(&library, "").is_empty());
    }

    #[test]
    fn channel_sort_uses_upload_time_then_source_order_and_leaves_other_views_in_order() {
        let mut library = Store::open(Path::new(":memory:"))
            .unwrap()
            .library(false, Path::new("."))
            .unwrap();
        let channel_id = library.channels[0].id.clone();
        for (id, title, date, rank) in [
            ("a", "Beta", Some(100), Some(2)),
            ("b", "delta", None, None),
            ("c", "alpha", Some(100), Some(1)),
            ("d", "Zulu", Some(200), Some(3)),
        ] {
            library.videos.push(Video {
                channel_id: Some(channel_id.clone()),
                title: title.into(),
                published_at: date,
                channel_position: rank,
                ..video(id)
            });
        }
        let ids = |selection: &Selection| {
            select_videos(&library, selection)
                .into_iter()
                .map(|v| v.id)
                .collect::<Vec<_>>()
        };
        let mut selection = Selection {
            channel_id: Some(channel_id),
            ..Default::default()
        };
        assert_eq!(ids(&selection), ["d", "c", "a", "b"]);
        selection.channel_sort = selection.channel_sort.next();
        assert_eq!(ids(&selection), ["a", "c", "d", "b"]);
        selection.channel_sort = selection.channel_sort.next();
        assert_eq!(ids(&selection), ["c", "a", "b", "d"]);
        selection.channel_sort = selection.channel_sort.next();
        assert_eq!(ids(&selection), ["d", "b", "a", "c"]);
        selection.channel_sort = selection.channel_sort.next();
        assert_eq!(ids(&selection), ["d", "c", "a", "b"]);
        selection.channel_id = None;
        assert_eq!(ids(&selection), ["a", "b", "c", "d"]);
    }

    #[test]
    fn favorite_playlist_includes_live_imports_but_not_hidden_upcoming_or_orphan_titles() {
        let mut library = Store::open(Path::new(":memory:"))
            .unwrap()
            .library(false, Path::new("."))
            .unwrap();
        let channel_id = library.channels[0].id.clone();
        library.channels[0].enabled = false;
        library.videos = vec![
            Video {
                channel_id: Some(channel_id),
                favorite: true,
                ..video("zXGb3k-A1Vo")
            },
            Video {
                favorite: true,
                live_status: "live".into(),
                ..video("3uCqB75sO6M")
            },
            Video {
                favorite: true,
                removed: true,
                ..video("E9D-BiX6a-4")
            },
            Video {
                favorite: true,
                blocked: true,
                ..video("dfzI0gIM5GE")
            },
            Video {
                favorite: true,
                live_status: "upcoming".into(),
                ..video("xHiee5gcwZ0")
            },
            Video {
                favorite: true,
                channel_id: Some("deleted-channel".into()),
                ..video("bcmTHIqefMk")
            },
            video("tRsQsTMvPNg"),
        ];
        assert_eq!(
            favorite_videos(&library)
                .iter()
                .map(|video| video.id.as_str())
                .collect::<Vec<_>>(),
            vec!["zXGb3k-A1Vo", "3uCqB75sO6M"]
        );
    }

    #[test]
    fn removing_the_last_title_hides_channel_and_favorites_without_erasing_membership() {
        let mut library = Store::open(Path::new(":memory:"))
            .unwrap()
            .library(false, Path::new("."))
            .unwrap();
        library.videos = vec![Video {
            channel_id: Some(library.channels[0].id.clone()),
            favorite: true,
            ..video("zXGb3k-A1Vo")
        }];
        assert_eq!(library_channels(&library, "").len(), 1);
        assert_eq!(favorite_videos(&library).len(), 1);
        library.videos[0].removed = true;
        assert!(library_channels(&library, "").is_empty());
        assert!(favorite_videos(&library).is_empty());
        assert!(library.videos[0].favorite);
        library.videos[0].removed = false;
        assert_eq!(library_channels(&library, "").len(), 1);
        assert_eq!(favorite_videos(&library).len(), 1);
        library.videos[0].favorite = false;
        assert!(favorite_videos(&library).is_empty());
        assert_eq!(library_channels(&library, "").len(), 1);
    }

    #[test]
    fn imported_titles_are_playable_without_channels_or_embedding_permission() {
        let mut library = Store::open(Path::new(":memory:"))
            .unwrap()
            .library(false, Path::new("."))
            .unwrap();
        library.channels.clear();
        library.videos = vec![
            video("zXGb3k-A1Vo"),
            Video {
                live_status: "live".into(),
                ..video("3uCqB75sO6M")
            },
        ];
        assert_eq!(select_videos(&library, &Selection::default()).len(), 2);
        assert!(can_play(&library.videos[0]));
        assert_eq!(
            select_videos(
                &library,
                &Selection {
                    live_only: true,
                    ..Default::default()
                }
            )
            .len(),
            1
        );
        let direct = library.videos[0].clone();
        library.videos[0].removed = true;
        assert!(
            resolve_queue(
                &library,
                &[direct.id.clone()],
                &HashSet::new(),
                Some(&direct)
            )
            .is_empty()
        );
    }

    #[test]
    fn manual_order_and_smart_exclusions_do_not_depend_on_channel_indexing_switch() {
        let mut library = Store::open(Path::new(":memory:"))
            .unwrap()
            .library(false, Path::new("."))
            .unwrap();
        library
            .channels
            .iter_mut()
            .find(|c| c.id == "seed-3")
            .unwrap()
            .enabled = false;
        let first = Video {
            channel_id: Some("seed-3".into()),
            category_id: Some("deep-space".into()),
            ..video("zXGb3k-A1Vo")
        };
        let second = Video {
            channel_id: Some("seed-3".into()),
            category_id: Some("deep-space".into()),
            ..video("3uCqB75sO6M")
        };
        library.videos = vec![first.clone(), second.clone()];
        library.playlists = vec![
            Playlist {
                id: "manual".into(),
                name: "Manuell".into(),
                kind: "manual".into(),
                category_id: None,
                items: vec![second.id.clone(), first.id.clone()],
                excluded: Vec::new(),
            },
            Playlist {
                id: "smart".into(),
                name: "Regel".into(),
                kind: "smart".into(),
                category_id: Some("deep-space".into()),
                items: Vec::new(),
                excluded: vec![second.id.clone()],
            },
        ];
        let manual = Selection {
            playlist_id: Some("manual".into()),
            ..Default::default()
        };
        assert_eq!(
            select_videos(&library, &manual)
                .iter()
                .map(|v| &v.id)
                .collect::<Vec<_>>(),
            vec![&second.id, &first.id]
        );
        assert_eq!(
            select_videos(
                &library,
                &Selection {
                    playlist_id: Some("smart".into()),
                    ..Default::default()
                }
            )
            .len(),
            1
        );
        library.videos[1].removed = true;
        assert_eq!(select_videos(&library, &manual).len(), 1);
        assert_eq!(
            select_videos(
                &library,
                &Selection {
                    show_hidden: true,
                    ..manual
                }
            )
            .len(),
            2
        );
        assert_eq!(library.playlists[0].items.len(), 2);
        assert!(
            select_videos(
                &library,
                &Selection {
                    playlist_id: Some("deleted-list".into()),
                    ..Default::default()
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn category_channel_search_favorites_and_live_filters_stay_independent() {
        let mut library = Store::open(Path::new(":memory:"))
            .unwrap()
            .library(false, Path::new("."))
            .unwrap();
        library.videos = vec![
            Video {
                title: "Night Mix".into(),
                channel_id: Some("seed-3".into()),
                category_id: Some("deep-space".into()),
                favorite: true,
                ..video("zXGb3k-A1Vo")
            },
            Video {
                channel_id: Some("seed-3".into()),
                live_status: "live".into(),
                ..video("3uCqB75sO6M")
            },
            Video {
                live_status: "upcoming".into(),
                ..video("E9D-BiX6a-4")
            },
            Video {
                removed: true,
                ..video("dfzI0gIM5GE")
            },
        ];
        assert_eq!(
            select_videos(
                &library,
                &Selection {
                    search: "SOUNDFLOW".into(),
                    ..Default::default()
                }
            )
            .len(),
            2
        );
        let mut channel_search = Selection {
            channel_id: Some("seed-3".into()),
            search: "SOUNDFLOW".into(),
            ..Default::default()
        };
        assert!(select_videos(&library, &channel_search).is_empty());
        channel_search.search = "IGHt MI".into();
        assert_eq!(
            select_videos(&library, &channel_search)[0].id,
            "zXGb3k-A1Vo"
        );
        let selected = select_videos(
            &library,
            &Selection {
                category_id: Some("deep-space".into()),
                search: "night".into(),
                favorites: true,
                ..Default::default()
            },
        );
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, "zXGb3k-A1Vo");
        assert_eq!(
            select_videos(
                &library,
                &Selection {
                    live_only: true,
                    ..Default::default()
                }
            )[0]
            .id,
            "3uCqB75sO6M"
        );
        assert_eq!(
            select_videos(
                &library,
                &Selection {
                    exclude_live: true,
                    ..Default::default()
                }
            )
            .len(),
            2
        );
        assert_eq!(
            select_videos(
                &library,
                &Selection {
                    show_hidden: true,
                    ..Default::default()
                }
            )
            .len(),
            4
        );
        assert!(!can_play(&library.videos[2]));
        library.channels.retain(|c| c.id != "seed-3");
        assert_eq!(select_videos(&library, &Selection::default()).len(), 1);
    }

    #[test]
    fn upcoming_tracks_follow_playback_across_the_end_of_the_queue() {
        let tracks = || ["a", "b", "c", "d"].map(video).to_vec();
        let ids = |current| {
            upcoming_tracks(tracks(), current)
                .into_iter()
                .map(|v| v.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Some("b")), ["c", "d", "a"]);
        assert_eq!(ids(Some("d")), ["a", "b", "c"]);
        assert_eq!(ids(Some("removed")), ["a", "b", "c", "d"]);
        assert_eq!(ids(None), ["a", "b", "c", "d"]);
        assert!(upcoming_tracks(vec![video("a")], Some("a")).is_empty());
        assert!(upcoming_tracks(Vec::new(), None).is_empty());
    }

    #[test]
    fn captured_queue_deduplicates_and_discards_removed_failed_or_deleted_titles() {
        let mut library = Store::open(Path::new(":memory:"))
            .unwrap()
            .library(false, Path::new("."))
            .unwrap();
        let indexed = Video {
            channel_id: Some("seed-3".into()),
            ..video("zXGb3k-A1Vo")
        };
        library.videos = vec![indexed.clone(), video("3uCqB75sO6M")];
        let queue = vec![
            "3uCqB75sO6M".into(),
            indexed.id.clone(),
            "3uCqB75sO6M".into(),
            "missing".into(),
        ];
        assert_eq!(
            resolve_queue(&library, &queue, &HashSet::new(), None)
                .iter()
                .map(|v| v.id.as_str())
                .collect::<Vec<_>>(),
            vec!["3uCqB75sO6M", "zXGb3k-A1Vo"]
        );
        assert!(
            select_videos(
                &library,
                &Selection {
                    channel_id: Some("unrelated".into()),
                    ..Default::default()
                }
            )
            .is_empty()
        );
        library.videos[1].removed = true;
        assert_eq!(
            resolve_queue(&library, &queue, &HashSet::new(), None).len(),
            1
        );
        assert!(
            resolve_queue(&library, &queue, &HashSet::from([indexed.id.clone()]), None).is_empty()
        );
        library.videos.clear();
        assert!(resolve_queue(&library, &queue, &HashSet::new(), Some(&indexed)).is_empty());
        let direct = video("3uCqB75sO6M");
        assert_eq!(
            resolve_queue(&library, &queue, &HashSet::new(), Some(&direct)).len(),
            1
        );
    }
}
