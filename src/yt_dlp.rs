//! Public YouTube metadata without downloads, local configuration or login cookies.
use crate::{
    input,
    model::{ChannelUpload, Metadata},
};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct YtDlp {
    executable: PathBuf,
}

pub struct Entry {
    pub channel_id: String,
    pub channel_title: String,
    pub video: Metadata,
}

impl YtDlp {
    pub fn new() -> Result<Self> {
        let executable = crate::runtime::file("STILL_YT_DLP", "yt-dlp.exe")?;
        Ok(Self { executable })
    }

    pub fn index(
        &self,
        url: &str,
        limit: u32,
        include_streams: bool,
        cancel: &AtomicBool,
        mut save: impl FnMut(Entry) -> Result<()>,
    ) -> Result<()> {
        let url = input::channel_url(url)?;
        let mut seen = HashSet::new();
        let mut identity = None;
        for tab in if include_streams {
            &['v', 's'][..]
        } else {
            &['v'][..]
        } {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            let tab = if *tab == 'v' { "videos" } else { "streams" };
            let mut command = self.command();
            command.args(["--flat-playlist", "--lazy-playlist", "--dump-json"]);
            command.args(["--extractor-args", "youtubetab:approximate_date"]);
            if limit != 0 {
                command.args(["--playlist-end", &limit.to_string()]);
            }
            command.arg("--").arg(format!("{url}/{tab}"));
            let output = stream_lines(command, cancel, |line| {
                let value: Value = serde_json::from_str(line)
                    .map_err(|_| anyhow!("yt-dlp hat unlesbare Metadaten geliefert."))?;
                if let Some(entry) = parse_entry(&value)? {
                    if identity.as_ref().is_some_and(|id| id != &entry.channel_id) {
                        bail!("Die Kanalliste enthält widersprüchliche Kanal-IDs.");
                    }
                    identity = Some(entry.channel_id.clone());
                    if seen.insert(entry.video.id.clone()) {
                        save(entry)?;
                    }
                }
                Ok(())
            })?;
            if cancel.load(Ordering::Acquire) {
                break;
            }
            if !output.status.success() && !missing_tab(&output.stderr, tab) {
                bail!("{}", extractor_error(&output.stderr));
            }
        }
        Ok(())
    }

    pub fn single(&self, id: &str, cancel: &AtomicBool) -> Result<Metadata> {
        self.lookup_single(id, cancel)?
            .ok_or_else(|| anyhow!("Das Video ist nicht mehr öffentlich verfügbar."))
    }

    pub fn lookup_single(&self, id: &str, cancel: &AtomicBool) -> Result<Option<Metadata>> {
        let id = input::video_id(id)?;
        let deno = crate::runtime::file("STILL_DENO", "deno.exe")?;
        let mut command = self.command();
        command.args(["--no-playlist", "--ignore-no-formats-error", "--retries", "0",
            "--extractor-retries", "0", "--socket-timeout", "8", "--js-runtimes"])
            .arg(format!("deno:{}", deno.display()))
            .args(["--print", "%(.{id,title,duration,live_status,is_live,availability,channel_id,channel,embeddable})j", "--"])
            .arg(format!("https://www.youtube.com/watch?v={id}"));
        let mut metadata = None;
        let output = stream_lines(command, cancel, |line| {
            let value: Value = serde_json::from_str(line)?;
            metadata = video_metadata(&value).filter(|video| video.id == id);
            Ok(())
        })?;
        if !output.status.success() {
            let error = output.stderr.to_lowercase();
            if [
                "this video has been removed",
                "this video is private",
                "private video.",
                "this video is no longer available",
            ]
            .iter()
            .any(|message| error.contains(message))
            {
                return Ok(None);
            }
            bail!("{}", extractor_error(&output.stderr));
        }
        metadata
            .map(Some)
            .ok_or_else(|| anyhow!("YouTube hat keine Videodaten geliefert."))
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command.args([
            "--ignore-config",
            "--skip-download",
            "--no-write-info-json",
            "--no-cache-dir",
            "--no-cookies",
            "--no-cookies-from-browser",
            "--no-warnings",
            "--no-progress",
            "--encoding",
            "utf-8",
            "--socket-timeout",
            "15",
            "--retries",
            "2",
            "--extractor-retries",
            "2",
        ]);
        command
    }
}

fn parse_entry(value: &Value) -> Result<Option<Entry>> {
    let Some(mut video) = video_metadata(value) else {
        return Ok(None);
    };
    video.upload.approximate_timestamp = value["timestamp"]
        .as_i64()
        .or_else(|| value["release_timestamp"].as_i64())
        .filter(|time| *time > 0);
    if video.upload.approximate_timestamp.is_none() {
        // Some entries supply only yt-dlp's YYYYMMDD publication date.
        video.upload.published_at = value["upload_date"]
            .as_str()
            .or_else(|| value["release_date"].as_str())
            .filter(|date| date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit()))
            .map(|date| format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]));
    }
    video.upload.position = value["playlist_index"]
        .as_u64()
        .and_then(|index| u32::try_from(index).ok())
        .filter(|index| *index > 0);
    let channel_id = value["playlist_channel_id"]
        .as_str()
        .or_else(|| value["channel_id"].as_str())
        .filter(|id| input::channel_id(id))
        .ok_or_else(|| anyhow!("yt-dlp hat keine gültige Kanal-ID geliefert."))?;
    let channel_title = value["playlist_channel"]
        .as_str()
        .or_else(|| value["channel"].as_str())
        .unwrap_or(channel_id);
    Ok(Some(Entry {
        channel_id: channel_id.into(),
        channel_title: channel_title.into(),
        video,
    }))
}

fn video_metadata(value: &Value) -> Option<Metadata> {
    let id = input::video_id(value["id"].as_str()?).ok()?;
    let title = value["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("YouTube");
    let live_status = match value["live_status"].as_str() {
        Some("is_upcoming") => "upcoming",
        Some("is_live") => "live",
        _ if value["is_live"].as_bool() == Some(true) => "live",
        _ => "none",
    };
    let duration = value["duration"]
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0)
        .unwrap_or(0.0)
        .min(u32::MAX as f64) as u64;
    // A flat channel list cannot prove embedding permission. The official
    // player checks availability at playback; explicit restrictions are kept.
    let embeddable = !matches!(
        value["availability"].as_str(),
        Some("private" | "premium_only" | "subscriber_only" | "needs_auth" | "unavailable")
    ) && value["embeddable"].as_bool() != Some(false);
    Some(Metadata {
        id,
        title: title.into(),
        upload: ChannelUpload::default(),
        duration,
        live_status: live_status.into(),
        embeddable,
    })
}

fn missing_tab(error: &str, tab: &str) -> bool {
    let error = error.to_lowercase();
    error.contains(&format!("does not have a {tab} tab"))
        || (tab == "videos" && error.contains("this channel has no uploads"))
}

fn extractor_error(error: &str) -> &'static str {
    let error = error.to_lowercase();
    if error.contains("sign in")
        || error.contains("confirm you're not a bot")
        || error.contains("429")
        || error.contains("too many requests")
    {
        "YouTube verlangt eine Anmeldung oder begrenzt den Abruf. Versuche es später oder wähle die optionale API-Indexierung."
    } else if error.contains("not available")
        || error.contains("does not exist")
        || error.contains("404")
    {
        "Der Kanal oder seine öffentliche Videoliste ist nicht verfügbar."
    } else {
        "yt-dlp konnte den Kanal nicht vollständig lesen. Prüfe die Verbindung; bereits importierte Videos bleiben erhalten."
    }
}

struct Output {
    status: ExitStatus,
    stderr: String,
}

// The one-file yt-dlp executable may start a second bootloader process.
// A Windows job contains both, including when the app itself exits abruptly.
#[cfg(windows)]
struct ProcessJob(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl ProcessJob {
    fn attach(child: &Child) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            bail!("Die Prozessverwaltung für yt-dlp konnte nicht eingerichtet werden.");
        }
        let job = Self(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as _,
                std::mem::size_of_val(&limits) as u32,
            )
        };
        if configured == 0
            || unsafe { AssignProcessToJobObject(handle, child.as_raw_handle()) } == 0
        {
            bail!("Die Prozessverwaltung für yt-dlp konnte nicht eingerichtet werden.");
        }
        Ok(job)
    }
    fn terminate(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}
#[cfg(windows)]
impl Drop for ProcessJob {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

struct ChildGuard {
    process: Child,
    #[cfg(windows)]
    job: Option<ProcessJob>,
}
impl ChildGuard {
    fn terminate(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        let _ = self.process.kill();
    }
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
        let _ = self.process.wait();
    }
}

fn stream_lines(
    mut command: Command,
    cancel: &AtomicBool,
    mut receive: impl FnMut(&str) -> Result<()>,
) -> Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = ChildGuard {
        process: command.spawn().map_err(|_| anyhow!(
            "yt-dlp konnte nicht gestartet werden. Prüfe, ob die mitgelieferte yt-dlp.exe vorhanden ist."))?,
        #[cfg(windows)] job: None,
    };
    #[cfg(windows)]
    {
        child.job = Some(ProcessJob::attach(&child.process)?);
    }
    let stdout = child
        .process
        .stdout
        .take()
        .ok_or_else(|| anyhow!("yt-dlp-Ausgabe fehlt."))?;
    let stderr = child
        .process
        .stderr
        .take()
        .ok_or_else(|| anyhow!("yt-dlp-Fehlerausgabe fehlt."))?;
    let (sender, receiver) = mpsc::sync_channel(8);
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let errors = thread::spawn(move || {
        let mut text = Vec::new();
        let mut buffer = [0; 4096];
        let mut stream = stderr;
        while let Ok(size) = stream.read(&mut buffer) {
            if size == 0 {
                break;
            }
            let keep = size.min(16384usize.saturating_sub(text.len()));
            text.extend_from_slice(&buffer[..keep]);
        }
        String::from_utf8_lossy(&text).into_owned()
    });
    let result = (|| {
        let mut last_output = Instant::now();
        let mut disconnected = false;
        loop {
            if cancel.load(Ordering::Acquire) {
                child.terminate();
                return child.process.wait().map_err(Into::into);
            }
            if last_output.elapsed() > Duration::from_secs(60) {
                bail!(
                    "yt-dlp hat seit einer Minute keine Daten geliefert. Der Abruf wurde beendet; gespeicherte Videos bleiben erhalten."
                );
            }
            if disconnected {
                thread::sleep(Duration::from_millis(100));
            } else {
                match receiver.recv_timeout(Duration::from_millis(100)) {
                    Ok(Ok(line)) => {
                        last_output = Instant::now();
                        if !line.trim().is_empty() {
                            receive(&line)?;
                        }
                    }
                    Ok(Err(_)) => bail!("Die yt-dlp-Ausgabe konnte nicht gelesen werden."),
                    Err(mpsc::RecvTimeoutError::Disconnected) => disconnected = true,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            if disconnected {
                if let Some(status) = child.process.try_wait()? {
                    return Ok(status);
                }
            }
        }
    })();
    // Drop the receiver before joining a potentially backpressured reader.
    drop(receiver);
    drop(child);
    let _ = reader.join();
    let stderr = errors.join().unwrap_or_default();
    Ok(Output {
        status: result?,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry() -> Value {
        json!({"id":"vGevHoi5WII", "title":"THE BLACK SUN",
        "playlist_channel_id":"UCtNbbKgQzfXfxMpnoDOQIdw", "playlist_channel":"SoundFlow Lab",
        "duration":5404.5})
    }

    #[test]
    fn flat_metadata_has_channel_identity_and_long_duration() {
        let parsed = parse_entry(&entry()).unwrap().unwrap();
        assert_eq!(parsed.channel_title, "SoundFlow Lab");
        assert_eq!(parsed.video.duration, 5404);
        assert!(parsed.video.embeddable);
        assert_eq!(parsed.video.live_status, "none");
        let mut value = entry();
        assert!(parsed.video.upload.approximate_timestamp.is_none());
        value["timestamp"] = json!(1_700_000_000);
        value["playlist_index"] = json!(7);
        let upload = parse_entry(&value).unwrap().unwrap().video.upload;
        assert_eq!(upload.approximate_timestamp, Some(1_700_000_000));
        assert_eq!(upload.position, Some(7));
        value["timestamp"] = Value::Null;
        value["upload_date"] = json!("20250123");
        assert_eq!(
            parse_entry(&value)
                .unwrap()
                .unwrap()
                .video
                .upload
                .published_at
                .as_deref(),
            Some("2025-01-23")
        );
        value["playlist_channel_id"] = json!("bad");
        assert!(parse_entry(&value).is_err());
        value["id"] = json!("playlist");
        assert!(parse_entry(&value).unwrap().is_none());
    }

    #[test]
    fn livestreams_upcoming_and_explicit_restrictions_are_preserved() {
        let mut value = entry();
        value["duration"] = Value::Null;
        value["live_status"] = json!("is_live");
        let video = parse_entry(&value).unwrap().unwrap().video;
        assert_eq!(video.duration, 0);
        assert_eq!(video.live_status, "live");
        value["live_status"] = json!("is_upcoming");
        value["availability"] = json!("private");
        let video = parse_entry(&value).unwrap().unwrap().video;
        assert_eq!(video.live_status, "upcoming");
        assert!(!video.embeddable);
    }

    #[test]
    fn errors_do_not_expose_helper_output_and_missing_tabs_are_specific() {
        assert!(missing_tab(
            "This channel does not have a streams tab",
            "streams"
        ));
        assert!(!missing_tab("HTTP Error 429", "streams"));
        assert!(!extractor_error("SECRET-LOCAL-PATH").contains("SECRET"));
    }

    #[test]
    fn old_settings_keep_preferences_and_select_keyless_indexing() {
        let settings: crate::model::Settings = serde_json::from_value(json!({
            "volume":23,"max_videos":50,"include_live":false,"theme":"dark"}))
        .unwrap();
        assert_eq!(settings.index_backend, "yt_dlp");
        assert_eq!(settings.volume, 23);
        assert!(!settings.include_live);
    }

    #[test]
    #[ignore = "requires bundled yt-dlp, Deno and a public YouTube connection"]
    fn public_single_video() {
        let id = "xHiee5gcwZ0";
        let metadata = YtDlp::new()
            .unwrap()
            .single(id, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(metadata.id, id);
        assert!(!metadata.title.is_empty() && metadata.title != "YouTube");
        assert!(metadata.duration > 0 || metadata.live_status == "live");
        println!(
            "{} | {} | {} s | {}",
            metadata.id, metadata.title, metadata.duration, metadata.live_status
        );
    }

    #[test]
    fn cancellation_terminates_the_spawned_process_promptly() {
        let cancel = AtomicBool::new(false);
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "yt_dlp::tests::process_sleeper",
                "--ignored",
                "--nocapture",
            ])
            .env("STILL_YTDLP_TEST_SLEEP", "1");
        let start = Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(250));
                cancel.store(true, Ordering::Release);
            });
            stream_lines(command, &cancel, |_| Ok(())).unwrap();
        });
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    #[ignore = "fixture executed only by the cancellation test"]
    fn process_sleeper() {
        if std::env::var_os("STILL_YTDLP_TEST_SLEEP").is_some() {
            thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    #[ignore = "explicit live test of public YouTube channels, no credentials"]
    fn live_public_channels_index() {
        let helper = YtDlp::new().unwrap();
        let cancel = AtomicBool::new(false);
        let mut uploads = Vec::new();
        helper
            .index("@soundflow_lab", 3, false, &cancel, |entry| {
                uploads.push(entry);
                Ok(())
            })
            .unwrap();
        assert_eq!(uploads.len(), 3);
        assert!(
            uploads
                .iter()
                .all(|e| e.channel_title == "SoundFlow Lab" && e.video.duration > 0)
        );
        let mut live = Vec::new();
        helper
            .index("@LofiGirl", 3, true, &cancel, |entry| {
                live.push(entry);
                Ok(())
            })
            .unwrap();
        assert!(live.iter().any(|e| e.video.live_status == "live"));
        // Exercise the actual one-file helper's process tree, not only the
        // deterministic sleeper fixture, while it is streaming a public list.
        let mut saved = 0;
        let mut cancelled_at = None;
        helper
            .index("@LofiGirl", 0, false, &cancel, |_| {
                saved += 1;
                if saved == 2 {
                    cancelled_at = Some(Instant::now());
                    cancel.store(true, Ordering::Release);
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(saved, 2);
        assert!(cancelled_at.unwrap().elapsed() < Duration::from_secs(5));
        println!(
            "yt-dlp: {} Uploads und {} LoFi-Girl-Einträge einschließlich Live, ohne Schlüssel/Cookies.",
            uploads.len(),
            live.len()
        );
        println!("Echter yt-dlp-Prozessbaum nach zwei Einträgen sauber abgebrochen.");
    }
}
