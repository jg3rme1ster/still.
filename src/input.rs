use anyhow::{Result, bail};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn identifier(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{prefix}-{time:x}-{:x}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

pub fn name(value: &str, limit: usize) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > limit || value.chars().any(char::is_control) {
        bail!("Bitte einen Namen mit 1 bis {limit} Zeichen eingeben.");
    }
    Ok(value.into())
}

/// Keep only channel identity. Watch links and automatic YouTube radio lists
/// must never silently become channel subscriptions.
pub fn channel_url(value: &str) -> Result<String> {
    let raw = value.trim();
    let value = if raw.starts_with('@') {
        format!("https://www.youtube.com/{raw}")
    } else if !raw.contains("://") {
        format!("https://{raw}")
    } else {
        raw.into()
    };
    let url = Url::parse(&value)?;
    if !matches!(url.scheme(), "https" | "http")
        || !matches!(
            url.host_str(),
            Some("youtube.com" | "www.youtube.com" | "m.youtube.com")
        )
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        bail!("Bitte einen YouTube-Kanal als @Handle oder youtube.com/@Handle eingeben.");
    }
    let decoded = percent_encoding::percent_decode_str(url.path()).decode_utf8()?;
    let path: Vec<&str> = decoded.trim_matches('/').split('/').collect();
    if path.first().is_some_and(|s| s.starts_with('@'))
        && path.len() <= 2
        && (path.len() == 1 || matches!(path[1], "videos" | "streams" | "featured" | "shorts"))
    {
        let handle = path[0].trim_start_matches('@');
        if !(3..=100).contains(&handle.chars().count())
            || !handle
                .chars()
                .all(|c| c.is_alphanumeric() || "_.-".contains(c))
        {
            bail!("Der Kanal-Handle ist ungültig.");
        }
        return Ok(format!("https://www.youtube.com/@{handle}"));
    }
    if path.len() >= 2
        && path[0] == "channel"
        && channel_id(path[1])
        && (path.len() == 2
            || (path.len() == 3 && matches!(path[2], "videos" | "streams" | "featured")))
    {
        return Ok(format!("https://www.youtube.com/channel/{}", path[1]));
    }
    bail!("Dieser Link ist kein Kanal. Verwende einen @Handle oder /channel/UC… .")
}

pub fn channel_id(value: &str) -> bool {
    value.len() == 24
        && value.starts_with("UC")
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

pub fn video_id(value: &str) -> Result<String> {
    let value = value.trim();
    let id = if value.len() == 11
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        value.to_string()
    } else {
        let url = Url::parse(value)
            .map_err(|_| anyhow::anyhow!("Bitte einen YouTube-Videolink eingeben."))?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            bail!("Bitte einen HTTPS-YouTube-Link verwenden.");
        }
        match url.host_str() {
            Some("youtu.be" | "www.youtu.be") => url.path().trim_matches('/').to_string(),
            Some("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com") => {
                if url.path() == "/watch" {
                    url.query_pairs()
                        .find(|(k, _)| k == "v")
                        .map(|(_, v)| v.into_owned())
                        .unwrap_or_default()
                } else {
                    ["/live/", "/shorts/", "/embed/"]
                        .iter()
                        .find_map(|prefix| url.path().strip_prefix(prefix))
                        .unwrap_or_default()
                        .trim_matches('/')
                        .to_string()
                }
            }
            _ => bail!("Bitte einen YouTube-Videolink verwenden."),
        }
    };
    if id.len() != 11
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        bail!("Die Video-ID ist ungültig.");
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_links_are_normalized_and_videos_rejected() {
        assert_eq!(
            channel_url("https://youtube.com/@LofiGirl/videos?app=desktop").unwrap(),
            "https://www.youtube.com/@LofiGirl"
        );
        assert!(channel_url("https://youtube.com/watch?v=zXGb3k-A1Vo").is_err());
        assert!(channel_url("https://youtube.com.evil.example/@LofiGirl").is_err());
        assert!(channel_url("https://x:secret@youtube.com/@LofiGirl").is_err());
        assert!(channel_url("https://youtube.com:443/@LofiGirl").is_ok());
    }
    #[test]
    fn video_links_discard_radio_parameters() {
        assert_eq!(
            video_id(
                "https://www.youtube.com/watch?v=xHiee5gcwZ0&list=RDxHiee5gcwZ0&start_radio=1"
            )
            .unwrap(),
            "xHiee5gcwZ0"
        );
        assert!(video_id("https://evil.example/watch?v=xHiee5gcwZ0").is_err());
    }

    #[test]
    fn share_links_accept_one_video_and_reject_other_sources() {
        for url in [
            " https://youtu.be/xHiee5gcwZ0?t=15 ",
            "https://m.youtube.com/shorts/xHiee5gcwZ0",
            "https://youtube.com/live/xHiee5gcwZ0",
            "https://www.youtube.com/embed/xHiee5gcwZ0",
            "https://music.youtube.com/watch?v=xHiee5gcwZ0&list=mix",
        ] {
            assert_eq!(video_id(url).unwrap(), "xHiee5gcwZ0");
        }
        for url in [
            "https://youtube.com/@LofiGirl",
            "https://youtube.com/playlist?list=xHiee5gcwZ0",
            "https://youtu.be/xHiee5gcwZ0/extra",
            "https://name@youtube.com/watch?v=xHiee5gcwZ0",
            "https://youtube.com:4242/watch?v=xHiee5gcwZ0",
            "https://soundcloud.com/a/b",
        ] {
            assert!(video_id(url).is_err(), "{url}");
        }
    }
}
