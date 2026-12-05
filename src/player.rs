//! libmpv lives on one worker. UI calls never wait for network or decoding.
use anyhow::{Context, Result, anyhow, bail};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackState {
    #[default]
    Idle,
    Loading,
    Playing,
    Paused,
    Ended,
    Error,
}
#[derive(Clone, Debug, Default)]
pub struct PlaybackSnapshot {
    pub generation: u64,
    pub state: PlaybackState,
    pub position: f64,
    pub duration: f64,
    pub volume: u8,
    pub video_id: String,
    pub title: String,
    pub error: Option<String>,
    pub has_video: bool,
    pub seekable: bool,
    pub is_live: bool,
}
enum Seek {
    Absolute(f64),
    Relative(f64),
}
enum Command {
    Load(u64, String, f64),
    Toggle,
    #[cfg(test)]
    Pause,
    Stop,
    Seek(u64, Seek),
    Volume(u8),
    Shutdown,
}
struct Inner {
    tx: mpsc::Sender<Command>,
    snapshot: Arc<Mutex<PlaybackSnapshot>>,
    worker: Option<thread::JoinHandle<()>>,
    generation: AtomicU64,
}
impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        // The native video parent must outlive mpv's decoder and child HWND.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
#[derive(Clone)]
pub struct NativePlayer(Arc<Inner>);
impl NativePlayer {
    pub fn new(video_hwnd: isize) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready) = mpsc::sync_channel(1);
        let snapshot = Arc::new(Mutex::new(PlaybackSnapshot {
            volume: 55,
            ..Default::default()
        }));
        let state = snapshot.clone();
        let worker = thread::Builder::new()
            .name("still-playback".into())
            .spawn(move || match Mpv::new(video_hwnd) {
                Ok(mpv) => {
                    if ready_tx.send(Ok(())).is_ok() {
                        playback_loop(mpv, rx, state);
                    }
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                }
            })?;
        ready
            .recv_timeout(Duration::from_secs(15))
            .context("Die Audio-Engine antwortet nicht.")?
            .map_err(|e| anyhow!(e))?;
        Ok(Self(Arc::new(Inner {
            tx,
            snapshot,
            worker: Some(worker),
            generation: AtomicU64::new(0),
        })))
    }
    fn send(&self, command: Command) -> Result<()> {
        self.0
            .tx
            .send(command)
            .map_err(|_| anyhow!("Die Audio-Engine ist beendet."))
    }
    pub fn load(&self, id: &str, position: f64) -> Result<u64> {
        crate::input::video_id(id)?;
        if !position.is_finite() {
            bail!("Ungültige Wiedergabeposition.");
        }
        let generation = self.0.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.send(Command::Load(generation, id.into(), position.max(0.)))?;
        Ok(generation)
    }
    pub fn toggle(&self) -> Result<()> {
        self.send(Command::Toggle)
    }
    #[cfg(test)]
    pub fn pause(&self) -> Result<()> {
        self.send(Command::Pause)
    }
    pub fn stop(&self) -> Result<()> {
        self.send(Command::Stop)
    }
    pub fn seek(&self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() || seconds < 0. {
            bail!("Ungültige Wiedergabeposition.");
        }
        let generation = self.0.generation.load(Ordering::Acquire);
        self.send(Command::Seek(generation, Seek::Absolute(seconds)))
    }
    pub fn seek_by(&self, generation: u64, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            bail!("Ungültige Sprungweite.");
        }
        self.send(Command::Seek(generation, Seek::Relative(seconds)))
    }
    pub fn set_volume(&self, volume: u8) -> Result<()> {
        self.send(Command::Volume(volume.min(100)))
    }
    pub fn snapshot(&self) -> PlaybackSnapshot {
        self.0
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

type Handle = *mut c_void;
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}
#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
    entry: i64,
    insert_id: i64,
    inserts: c_int,
}
// Function pointers remain valid because the library outlives the handle.
struct Mpv {
    _library: Library,
    ctx: Handle,
    option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    property: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    event: unsafe extern "C" fn(Handle, f64) -> *const Event,
    free: unsafe extern "C" fn(*mut c_void),
    destroy: unsafe extern "C" fn(Handle),
    error: unsafe extern "C" fn(c_int) -> *const c_char,
}
impl Mpv {
    fn new(hwnd: isize) -> Result<Self> {
        let dll = crate::runtime::file("STILL_MPV", "libmpv-2.dll")?;
        let ytdlp = crate::runtime::file("STILL_YT_DLP", "yt-dlp.exe")?;
        let deno = crate::runtime::file("STILL_DENO", "deno.exe")?;
        // Resolve mpv's dependencies in its own lib directory and System32;
        // neither PATH nor the working directory participates in DLL lookup.
        #[cfg(windows)]
        let library = unsafe {
            libloading::os::windows::Library::load_with_flags(
                &dll,
                libloading::os::windows::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                    | libloading::os::windows::LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map(Library::from)
        .context("libmpv konnte nicht geladen werden.")?;
        #[cfg(not(windows))]
        let library =
            unsafe { Library::new(dll) }.context("libmpv konnte nicht geladen werden.")?;
        unsafe {
            let create = *library.get::<unsafe extern "C" fn() -> Handle>(b"mpv_create\0")?;
            let initialize =
                *library.get::<unsafe extern "C" fn(Handle) -> c_int>(b"mpv_initialize\0")?;
            let mut mpv = Self {
                option: *library.get(b"mpv_set_option_string\0")?,
                property: *library.get(b"mpv_set_property_string\0")?,
                get: *library.get(b"mpv_get_property_string\0")?,
                command: *library.get(b"mpv_command\0")?,
                event: *library.get(b"mpv_wait_event\0")?,
                free: *library.get(b"mpv_free\0")?,
                destroy: *library.get(b"mpv_terminate_destroy\0")?,
                error: *library.get(b"mpv_error_string\0")?,
                ctx: std::ptr::null_mut(),
                _library: library,
            };
            mpv.ctx = create();
            if mpv.ctx.is_null() {
                bail!("libmpv konnte nicht initialisiert werden.");
            }
            for (name, value) in [
                ("config", "no"),
                ("load-scripts", "no"),
                ("terminal", "no"),
                ("idle", "yes"),
                ("keep-open", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("input-cursor", "no"),
                ("audio-display", "no"),
                ("sub-visibility", "no"),
                ("ytdl", "yes"),
                ("vid", "auto"),
                (
                    "ytdl-format",
                    "bestvideo[height<=480]+bestaudio/best[height<=480]/best",
                ),
                ("volume", "55"),
                ("hwdec", "auto-safe"),
                ("cache-secs", "15"),
                ("demuxer-max-bytes", "16MiB"),
                ("demuxer-max-back-bytes", "4MiB"),
                ("network-timeout", "20"),
                ("force-window", "no"),
                ("vo", "gpu"),
                ("gpu-api", "d3d11"),
            ] {
                mpv.set_option(name, value)?;
            }
            if hwnd != 0 {
                mpv.set_option("wid", &hwnd.to_string())?;
            }
            // Network tests decode the selected video without opening a window.
            // The application always supplies its own native video parent.
            #[cfg(test)]
            if hwnd == 0 {
                mpv.set_option("vo", "null")?;
            }
            // mpv's key/value option format uses %-length quoting for commas in paths.
            mpv.set_option(
                "script-opts",
                &format!(
                    "ytdl_hook-ytdl_path={}",
                    option_quote(&ytdlp.to_string_lossy())
                ),
            )?;
            mpv.set_option(
                "ytdl-raw-options",
                &format!(
                    "ignore-config=,no-playlist=,js-runtimes={}",
                    option_quote(&format!("deno:{}", deno.display()))
                ),
            )?;
            mpv.check(initialize(mpv.ctx))?;
            Ok(mpv)
        }
    }
    fn check(&self, code: c_int) -> Result<()> {
        if code < 0 {
            bail!(
                "Audio-Engine: {}",
                unsafe { CStr::from_ptr((self.error)(code)) }.to_string_lossy()
            );
        }
        Ok(())
    }
    fn set_option(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (CString::new(name)?, CString::new(value)?);
        self.check(unsafe { (self.option)(self.ctx, n.as_ptr(), v.as_ptr()) })
            .with_context(|| format!("Audio-Option {name}"))
    }
    fn set(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (CString::new(name)?, CString::new(value)?);
        self.check(unsafe { (self.property)(self.ctx, n.as_ptr(), v.as_ptr()) })
    }
    fn get(&self, name: &str) -> Option<String> {
        let n = CString::new(name).ok()?;
        let ptr = unsafe { (self.get)(self.ctx, n.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.free)(ptr.cast()) };
        Some(text)
    }
    fn number(&self, name: &str) -> f64 {
        self.get(name)
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite())
            .unwrap_or(0.)
    }
    fn command(&self, args: &[&str]) -> Result<()> {
        let strings: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s))
            .collect::<std::result::Result<_, _>>()?;
        let mut pointers: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        pointers.push(std::ptr::null());
        self.check(unsafe { (self.command)(self.ctx, pointers.as_ptr()) })
    }
    fn load(&self, id: &str, position: f64) -> Result<i64> {
        // Audio and video share one load. Visibility belongs to the HWND/UI,
        // so changing the surface never reloads media or resets a live stream.
        self.set("pause", "no")?;
        self.command(&[
            "loadfile",
            &format!("https://www.youtube.com/watch?v={id}"),
            "replace",
            "-1",
            &format!("start={:.3}", position.max(0.)),
        ])?;
        let playlist: serde_json::Value =
            serde_json::from_str(&self.get("playlist").unwrap_or_default())?;
        playlist
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v["id"].as_i64())
            .ok_or_else(|| anyhow!("Der Titel konnte nicht geladen werden."))
    }
}
impl Drop for Mpv {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe { (self.destroy)(self.ctx) };
        }
    }
}
fn option_quote(value: &str) -> String {
    format!("%{}%{value}", value.len())
}

fn playback_loop(mpv: Mpv, rx: mpsc::Receiver<Command>, shared: Arc<Mutex<PlaybackSnapshot>>) {
    let mut state = PlaybackSnapshot {
        volume: 55,
        ..Default::default()
    };
    let (mut expected, mut started) = (None, None);
    let mut loaded = false;
    let mut poll = Instant::now();
    loop {
        for command in rx.try_iter() {
            let result = match command {
                Command::Shutdown => return,
                Command::Load(generation, id, position) => {
                    expected = None;
                    started = None;
                    state.generation = generation;
                    state.video_id = id;
                    state.position = position;
                    state.duration = 0.;
                    state.title.clear();
                    state.has_video = false;
                    state.seekable = false;
                    state.is_live = false;
                    state.error = None;
                    state.state = PlaybackState::Loading;
                    loaded = false;
                    mpv.load(&state.video_id, position)
                        .map(|id| expected = Some(id))
                }
                Command::Stop => {
                    expected = None;
                    loaded = false;
                    state.state = PlaybackState::Idle;
                    state.video_id.clear();
                    state.has_video = false;
                    state.seekable = false;
                    state.is_live = false;
                    mpv.command(&["stop"])
                }
                Command::Toggle => mpv.command(&["cycle", "pause"]),
                #[cfg(test)]
                Command::Pause => mpv.set("pause", "yes"),
                Command::Seek(generation, target) => {
                    if generation == state.generation
                        && state.seekable
                        && !state.is_live
                        && state.duration > 0.
                    {
                        // libmpv accumulates relative seeks even between position polls.
                        let (seconds, mode) = match target {
                            Seek::Absolute(seconds) => {
                                (seconds.min(state.duration), "absolute+exact")
                            }
                            Seek::Relative(seconds) => (seconds, "relative+exact"),
                        };
                        mpv.command(&["seek", &seconds.to_string(), mode])
                    } else {
                        Ok(())
                    }
                }
                Command::Volume(volume) => {
                    state.volume = volume;
                    mpv.set("volume", &volume.to_string())
                }
            };
            if let Err(error) = result {
                expected = None;
                started = None;
                let _ = mpv.command(&["stop"]);
                state.state = PlaybackState::Error;
                state.has_video = false;
                state.seekable = false;
                state.error = Some(error.to_string());
                loaded = false;
            }
        }
        // Read event data before the next wait_event: mpv owns these pointers.
        let event = unsafe { &*(mpv.event)(mpv.ctx, 0.05) };
        match event.id {
            1 => return,
            6 if !event.data.is_null() => {
                started = Some(unsafe { *event.data.cast::<i64>() });
            }
            8 if started.is_some() && started == expected => {
                loaded = true;
                state.title = mpv.get("media-title").unwrap_or_default();
                // ytdl_hook exposes its existing extraction result. Read this
                // once per load, rather than launching another network helper.
                state.is_live = resolved_live_status(
                    &state.video_id,
                    mpv.get("metadata/by-key/ytdl_is_live").as_deref(),
                    mpv.get("user-data/mpv/ytdl/json-subprocess-result")
                        .as_deref(),
                );
                state.state = if mpv.get("pause").as_deref() == Some("yes") {
                    PlaybackState::Paused
                } else {
                    PlaybackState::Playing
                };
            }
            7 if !event.data.is_null() => {
                let end = unsafe { &*event.data.cast::<EndFile>() };
                if Some(end.entry) == expected {
                    loaded = false;
                    state.has_video = false;
                    state.seekable = false;
                    if end.reason == 0 {
                        state.state = PlaybackState::Ended;
                    } else if end.reason == 4 {
                        state.state = PlaybackState::Error;
                        state.error = Some("YouTube konnte den Titel nicht bereitstellen. Bitte erneut versuchen oder einen anderen Titel wählen.".into());
                    }
                }
            }
            _ => {}
        }
        if loaded && poll.elapsed() >= Duration::from_millis(200) {
            state.position = mpv.number("time-pos");
            state.duration = mpv.number("duration");
            state.has_video = mpv.number("vid") > 0.;
            state.seekable = !state.is_live && mpv.get("seekable").as_deref() == Some("yes");
            state.state = if mpv.get("pause").as_deref() == Some("yes") {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
            poll = Instant::now();
        }
        *shared.lock().unwrap_or_else(|e| e.into_inner()) = state.clone();
    }
}

fn resolved_live_status(id: &str, metadata: Option<&str>, extracted: Option<&str>) -> bool {
    let value = extracted
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .filter(|result| result["status"].as_i64() == Some(0))
        .and_then(|result| {
            result["stdout"]
                .as_str()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        });
    if let Some(value) = value {
        // Never use a cached resolver result from the previously played title.
        if value["id"].as_str() == Some(id) {
            return value["is_live"].as_bool() == Some(true)
                || value["live_status"].as_str() == Some("is_live");
        }
    }
    metadata == Some("true")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(
        player: &NativePlayer,
        predicate: impl Fn(&PlaybackSnapshot) -> bool,
    ) -> PlaybackSnapshot {
        let deadline = Instant::now() + Duration::from_secs(50);
        loop {
            let state = player.snapshot();
            assert_ne!(state.state, PlaybackState::Error, "{:?}", state.error);
            if predicate(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "Playback timeout: {state:?}");
            thread::sleep(Duration::from_millis(100));
        }
    }
    #[test]
    fn option_paths_are_length_quoted_in_bytes() {
        assert_eq!(option_quote("C:/Müsik,a"), "%11%C:/Müsik,a");
    }
    #[test]
    fn live_status_uses_current_resolver_result_and_distinguishes_recordings() {
        fn result(value: serde_json::Value) -> String {
            serde_json::json!({"status": 0, "stdout": value.to_string()}).to_string()
        }
        assert!(resolved_live_status("live1234567", Some("true"), None));
        assert!(resolved_live_status(
            "live1234567",
            None,
            Some(&result(
                serde_json::json!({"id":"live1234567","is_live":true})
            ))
        ));
        assert!(resolved_live_status(
            "live1234567",
            None,
            Some(&result(
                serde_json::json!({"id":"live1234567","live_status":"is_live"})
            ))
        ));
        assert!(!resolved_live_status(
            "archive1234",
            Some("true"),
            Some(&result(
                serde_json::json!({"id":"archive1234","is_live":false,"live_status":"was_live"})
            ))
        ));
        assert!(!resolved_live_status(
            "archive1234",
            None,
            Some(&result(
                serde_json::json!({"id":"live1234567","is_live":true})
            ))
        ));
        assert!(!resolved_live_status(
            "archive1234",
            None,
            Some("invalid JSON")
        ));
        assert!(!resolved_live_status(
            "archive1234",
            None,
            Some(r#"{"status":1,"stdout":"{\"id\":\"archive1234\",\"is_live\":true}"}"#)
        ));
    }
    #[test]
    #[ignore = "Requires bundled libmpv, yt-dlp and Deno"]
    fn bundled_engine_initializes_without_webview() {
        let mpv = Mpv::new(0).unwrap();
        assert!(mpv.get("mpv-version").is_some());
    }
    #[test]
    #[ignore = "Real, muted public YouTube playback; requires bundled runtime"]
    fn native_playback_pause_seek_reload_and_shutdown() {
        let player = NativePlayer::new(0).unwrap();
        player.set_volume(0).unwrap();
        let first = player.load("zXGb3k-A1Vo", 0.).unwrap();
        let playing = wait(&player, |s| {
            s.generation == first
                && s.state == PlaybackState::Playing
                && s.position >= 1.
                && s.has_video
                && s.seekable
        });
        assert!(!playing.is_live);
        player.pause().unwrap();
        wait(&player, |s| s.state == PlaybackState::Paused);
        player.seek(60.).unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Paused && (s.position - 60.).abs() < 1.
        });
        player.seek_by(first, -15.).unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Paused && (s.position - 45.).abs() < 1.
        });
        player.seek_by(first, 15.).unwrap();
        player.seek_by(first, 15.).unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Paused && (s.position - 75.).abs() < 1.
        });
        let second = player.load("zXGb3k-A1Vo", 30.).unwrap();
        assert!(second > first);
        wait(&player, |s| {
            s.generation == second && s.state == PlaybackState::Playing && s.position >= 30.
        });
        player.seek_by(first, 15.).unwrap();
        player.seek_by(second, 15.).unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Playing && (45. ..50.).contains(&s.position)
        });
        player.stop().unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Idle && s.video_id.is_empty()
        });
        drop(player); // Must join the mpv worker before its video parent disappears.
    }

    #[test]
    #[ignore = "Real, muted public YouTube livestream; requires bundled runtime"]
    fn native_live_stream_loads_video_and_rejects_seeking() {
        let player = NativePlayer::new(0).unwrap();
        player.set_volume(0).unwrap();
        let generation = player.load("tRsQsTMvPNg", 0.).unwrap();
        let live = wait(&player, |s| {
            s.generation == generation && s.state == PlaybackState::Playing && s.has_video
        });
        assert!(
            live.is_live,
            "Expected the public Claude FM stream: {live:?}"
        );
        assert!(!live.seekable);
        player.pause().unwrap();
        let paused = wait(&player, |s| s.state == PlaybackState::Paused);
        player.seek(0.).unwrap();
        player.seek_by(generation, 15.).unwrap();
        thread::sleep(Duration::from_millis(400));
        let after = player.snapshot();
        assert_eq!(after.state, PlaybackState::Paused);
        assert_eq!(after.generation, generation);
        assert!((after.position - paused.position).abs() < 1.);
        assert!(after.has_video && after.is_live && !after.seekable);
        player.stop().unwrap();
        wait(&player, |s| s.state == PlaybackState::Idle);
    }
}
