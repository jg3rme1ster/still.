use crate::{
    input,
    model::{ChannelUpload, Metadata},
};
use anyhow::{Result, anyhow, bail};
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;

pub struct YouTube {
    client: Client,
    key: String,
    endpoint: String,
}
pub struct ResolvedChannel {
    pub id: String,
    pub title: String,
    pub uploads: String,
}
pub struct UploadPage {
    pub ids: Vec<String>,
    pub next: Option<String>,
}

impl YouTube {
    pub fn new(key: String) -> Result<Self> {
        Ok(Self {
            key,
            endpoint: "https://www.googleapis.com/youtube/v3".into(),
            client: Client::builder()
                .https_only(true)
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(25))
                .user_agent(concat!("still-radio/", env!("CARGO_PKG_VERSION")))
                .build()?,
        })
    }

    #[cfg(test)]
    pub(crate) fn fixture(address: std::net::SocketAddr) -> Self {
        assert!(address.ip().is_loopback());
        Self {
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap(),
            key: String::new(),
            endpoint: format!("http://{address}"),
        }
    }

    async fn get(&self, resource: &str, query: &[(&str, String)]) -> Result<Value> {
        for attempt in 0..3 {
            // Never expose reqwest's URL-bearing errors: the query contains the key.
            let response=self.client.get(format!("{}/{resource}", self.endpoint))
                .query(query).query(&[("key",&self.key)]).send().await
                .map_err(|_|anyhow!("YouTube ist nicht erreichbar. Prüfe die Internetverbindung und versuche es erneut."))?;
            let status = response.status();
            if (status.is_server_error() || status.as_u16() == 429) && attempt < 2 {
                tokio::time::sleep(Duration::from_millis(500 * (attempt + 1))).await;
                continue;
            }
            let value: Value = response
                .json()
                .await
                .map_err(|_| anyhow!("YouTube hat keine lesbare API-Antwort geliefert."))?;
            if !status.is_success() {
                bail!("{}", api_error(status.as_u16(), &value));
            }
            return Ok(value);
        }
        bail!("Die YouTube-Anfrage konnte nicht abgeschlossen werden.")
    }

    pub async fn resolve(&self, url: &str, known_id: Option<&str>) -> Result<ResolvedChannel> {
        let normalized = input::channel_url(url)?;
        let parsed = url::Url::parse(&normalized)?;
        let segments: Vec<&str> = parsed.path().trim_matches('/').split('/').collect();
        let (filter, value) = if let Some(id) = known_id {
            ("id", id.to_string())
        } else if segments[0] == "channel" {
            ("id", segments[1].to_string())
        } else {
            (
                "forHandle",
                percent_encoding::percent_decode_str(segments[0])
                    .decode_utf8()?
                    .into_owned(),
            )
        };
        let data = self
            .get(
                "channels",
                &[("part", "snippet,contentDetails".into()), (filter, value)],
            )
            .await?;
        let item = data["items"]
            .as_array()
            .and_then(|a| a.first())
            .ok_or_else(|| anyhow!("Dieser Kanal wurde von YouTube nicht gefunden."))?;
        let channel = ResolvedChannel {
            id: item["id"].as_str().unwrap_or_default().into(),
            title: item["snippet"]["title"].as_str().unwrap_or_default().into(),
            uploads: item["contentDetails"]["relatedPlaylists"]["uploads"]
                .as_str()
                .unwrap_or_default()
                .into(),
        };
        if !input::channel_id(&channel.id) || channel.uploads.is_empty() {
            bail!("Der Kanal hat keine abrufbare Upload-Liste.");
        }
        Ok(channel)
    }

    pub async fn uploads(&self, playlist: &str, token: Option<&str>) -> Result<UploadPage> {
        let mut query = vec![
            ("part", "contentDetails".into()),
            ("playlistId", playlist.into()),
            ("maxResults", "50".into()),
        ];
        if let Some(token) = token {
            query.push(("pageToken", token.into()));
        }
        let data = self.get("playlistItems", &query).await?;
        let ids = data["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["contentDetails"]["videoId"].as_str())
            .filter(|id| input::video_id(id).is_ok())
            .map(str::to_string)
            .collect();
        Ok(UploadPage {
            ids,
            next: data["nextPageToken"].as_str().map(str::to_string),
        })
    }

    pub async fn videos(&self, ids: &[String]) -> Result<Vec<Metadata>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        if ids.len() > 50 {
            bail!("Zu viele Video-IDs in einer Anfrage.");
        }
        let data = self
            .get(
                "videos",
                &[
                    ("part", "snippet,contentDetails,status".into()),
                    ("id", ids.join(",")),
                ],
            )
            .await?;
        Ok(parse_videos(&data))
    }

    pub async fn live_videos(&self, channel_id: &str) -> Result<Vec<String>> {
        let data = self
            .get(
                "search",
                &[
                    ("part", "id".into()),
                    ("channelId", channel_id.into()),
                    ("type", "video".into()),
                    ("eventType", "live".into()),
                    ("maxResults", "50".into()),
                ],
            )
            .await?;
        Ok(data["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["id"]["videoId"].as_str())
            .filter(|id| input::video_id(id).is_ok())
            .map(str::to_string)
            .collect())
    }
}

fn parse_videos(data: &Value) -> Vec<Metadata> {
    data["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let id = v["id"].as_str()?;
            if input::video_id(id).is_err() {
                return None;
            }
            Some(Metadata {
                id: id.into(),
                title: v["snippet"]["title"].as_str()?.into(),
                upload: ChannelUpload {
                    published_at: v["snippet"]["publishedAt"].as_str().map(str::to_owned),
                    ..Default::default()
                },
                duration: duration_seconds(
                    v["contentDetails"]["duration"].as_str().unwrap_or("PT0S"),
                )
                .unwrap_or(0),
                live_status: v["snippet"]["liveBroadcastContent"]
                    .as_str()
                    .unwrap_or("none")
                    .into(),
                embeddable: v["status"]["embeddable"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

fn api_error(status: u16, data: &Value) -> String {
    match data["error"]["errors"][0]["reason"].as_str().unwrap_or("") {
        "quotaExceeded" | "dailyLimitExceeded" => "Das tägliche YouTube-API-Kontingent ist aufgebraucht. Bereits gespeicherte Videos bleiben abspielbar.".into(),
        "keyInvalid" | "accessNotConfigured" | "ipRefererBlocked" => "Prüfe den API-Schlüssel, die aktivierte YouTube Data API v3 und die Einschränkungen des Schlüssels.".into(),
        "playlistNotFound" | "channelNotFound" => "Dieser Kanal oder seine Upload-Liste ist nicht mehr verfügbar.".into(),
        _ if status==400 || status==401 || status==403 => "YouTube hat den Zugriff abgelehnt. Prüfe den API-Schlüssel und seine Berechtigungen.".into(),
        _ => format!("YouTube-Anfrage fehlgeschlagen (HTTP {status})."),
    }
}

fn duration_seconds(value: &str) -> Option<u64> {
    if !value.starts_with('P') {
        return None;
    }
    let mut number = 0_u64;
    let mut total = 0_u64;
    let mut time = false;
    for c in value[1..].chars() {
        if c == 'T' {
            time = true;
            continue;
        }
        if let Some(d) = c.to_digit(10) {
            number = number.checked_mul(10)?.checked_add(d as u64)?;
            continue;
        }
        let unit = match c {
            'D' if !time => 86400,
            'H' if time => 3600,
            'M' if time => 60,
            'S' if time => 1,
            _ => return None,
        };
        total = total.checked_add(number.checked_mul(unit)?)?;
        number = 0;
    }
    if number != 0 { None } else { Some(total) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn youtube_durations_cover_long_mixes_and_live_streams() {
        assert_eq!(duration_seconds("P1DT2H3M4S"), Some(93784));
        assert_eq!(duration_seconds("PT0S"), Some(0));
        assert_eq!(duration_seconds("PT2H"), Some(7200));
        assert_eq!(duration_seconds("garbage"), None);
    }
    #[test]
    fn response_distinguishes_unembeddable_and_upcoming_items() {
        let data = serde_json::json!({"items":[{"id":"zXGb3k-A1Vo","snippet":{"title":"Live","liveBroadcastContent":"upcoming","publishedAt":"2025-06-12T09:18:35Z"},"contentDetails":{"duration":"PT0S"},"status":{"embeddable":false}}]});
        let items = parse_videos(&data);
        assert_eq!(items.len(), 1);
        assert!(!items[0].embeddable);
        assert_eq!(items[0].live_status, "upcoming");
        assert_eq!(
            items[0].upload.published_at.as_deref(),
            Some("2025-06-12T09:18:35Z")
        );
    }
    #[test]
    fn error_messages_never_echo_remote_response_or_key() {
        let value = serde_json::json!({"error":{"message":"SECRET_API_KEY","errors":[{"reason":"quotaExceeded"}]}});
        let message = api_error(403, &value);
        assert!(message.contains("Kontingent"));
        assert!(!message.contains("SECRET"));
    }
}
