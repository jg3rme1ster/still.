# still. 0.0.13

still. is a portable YouTube radio player for Windows x64. Keep a live station playing from the system tray, browse the videos from your favorite channels, or build a playlist in your own order. The player runs natively in Rust with GPUI, libmpv and SQLite.

## Download and start

1. Download **release.zip** from [GitHub Releases](https://github.com/jg3rme1ster/still./releases/latest).
2. Extract the entire archive into a folder you can write to.
3. Start `still-radio.exe`. Keep the included `lib` folder next to it.

The release includes the player, `libmpv-2.dll`, `yt-dlp.exe` and `deno.exe`. Deno helps yt-dlp resolve YouTube videos. The package runs without a separate Python, ffmpeg or WebView2 installation. By default, the player stores your library in a `data` folder next to the executable. Set `STILL_DATA_DIR` to use another location.

### Updates

Since 0.0.12, still. checks GitHub for stable releases on startup and once a day while it is running. Open **Settings → Check for updates** to check manually. When a release is available, **Install & restart** downloads it, verifies its size and SHA-256 checksum against GitHub, and checks the four program files. The player then saves its playback position, installs the update, and restarts. The updater uses Windows PowerShell and needs write access to the program folder.

If you have 0.0.12, open the settings tab at the bottom right and use the install-and-restart action to switch to the English interface. For 0.0.11 or earlier, quit still. from the tray and copy the new executable and `lib` folder into your existing program folder. Both methods keep your library, playlists and settings in place.

## Player and system tray

The compact player has four tabs at the bottom: **Player**, **Library**, **Playlists** and **Settings**. Switch to the full window when you need more room. The compact and full layouts target 430 × 820 and 1180 × 820 respectively and fit within the monitor’s work area. Drag the app header to move the window.

- **Hover over the tray icon** for a compact preview. Moving the pointer away hides it. Click the icon to pin the player open and click again to hide it. Returning from the full window puts the compact player above the tray icon, within the screen edges.
- **Right-click the icon** to open either view, play or pause, skip tracks, or quit. Windows draws the tray menu using its system colors and high-contrast settings. The header’s tray button and Alt+F4 hide the window. Opening still. again with the same data folder brings back the running instance.
- **Select a track** to start its queue. Browse the library while it plays. The compact player shows the queue below the current track. The full window displays it alongside the player. When shuffle is off, the next track is at the top. The transport controls stay in place, and the other compact tabs have a mini player.
- **Toggle the camera** to switch between the video and the animated record. Audio and video load together, so switching preserves the position and pause state. The record and equalizer animate at up to 24 frames per second and rest while paused, hidden or when Windows animations are off.
- **Hover over the video or record** to seek back or forward 15 seconds. The left and right controls also work while paused. For live streams, the seek bar is disabled and the seek controls are hidden.
- **Use the share icon** beside the camera to open the current video on YouTube. Click outside a track or channel dialog to dismiss it.

New libraries start with video hidden. Existing libraries keep their preferences. Older WebView profiles can remain in place.

## Library, channels and radio

A new library contains the 22 channel sources in `channels.json`. Refresh the channels to populate the library. It starts without demo tracks or automatically generated playlists. The mixed-content `@claude` channel starts with indexing turned off. `@loficlaude` is a separate source.

**Library → Channels** shows channels with available tracks. Click a row to open the channel and a track to play it. Starred channels appear first, with alphabetical order inside each group. In a channel, the sort button cycles through **Newest first**, **Oldest first**, **A–Z** and **Z–A**. Time-based sorting uses the YouTube publication date and puts unknown dates last. The refresh icon beside the star indexes that channel.

Channels, tracks, individual videos and radio stations scroll continuously. The search field stays at the top. Channel search matches channel names and track titles. Inside a channel it searches that channel’s titles. Use **×** to clear a query. Each list remembers its search, scroll position and **Show removed** setting across navigation and restarts. The three-dot menu can open a channel or track on YouTube.

**Settings → Manage channels** lists all sources, including empty channels. Use **+** to add one. Each channel has actions to refresh it, include it in a full refresh, or remove it. Turning indexing off keeps existing tracks available. Removing a channel clears its indexed metadata and associated playlist references. Videos you explicitly saved or imported stay in your library.

**Library → Individual videos → +** accepts a public YouTube link. Choose **Play** to listen immediately or **Save** to keep it without interrupting playback. Links to the same video resolve to a single entry. Known titles are available immediately. For new links, yt-dlp fetches the title, duration and live status in the background. If YouTube is unavailable, the player keeps the video ID and retries when the link is added again or the app restarts.

**Library → Radio** contains streams that were live at the last refresh. Click a station to play it and click again to pause or resume. Scheduled streams and recorded mixes are excluded. YouTube can restrict playback when it requires sign-in or when a video is private, deleted or region-restricted.

## Playlists and favorites

Create a playlist, add tracks and put them in the order you want. A track can belong to several playlists. Removing it from one playlist leaves its other entries intact. **Favorites** appears automatically when at least one available track has a filled heart. Removing the last favorite hides the playlist.

Use a track’s menu to add it to a playlist, remove it from the library, or restore it under **Show removed**. These choices survive reindexing and metadata expiry. Imported or older smart playlists retain their rules when renamed. Older libraries migrate custom lists and only remove the unmodified category playlists generated by early versions. Legacy category assignments remain available for playlist-file compatibility.

### Import and export

Use **Import** and **Export** in the Playlists tab. The overview exports all playlists to JSON. An individual playlist can also be saved as M3U8.

| Format | Contents |
| --- | --- |
| JSON | One or more playlists with names, types, manual order, smart rules, exclusions and track snapshots. |
| M3U8 or M3U | One ordered list with a name, track titles, durations and public YouTube links. |

The JSON format uses `"format": "still-playlists"` and `"version": 1`. Category names and stable YouTube video IDs travel with the file. API keys, cookies, temporary stream URLs, playback positions and local paths are excluded.

Imports create new playlists in one transaction. Reimporting the same file creates another copy. Existing hide and block choices take precedence. Imported tracks play without a channel subscription, and imported favorites appear in Favorites. For a missing title, the player displays `YouTube · <video ID>`. A later channel refresh can supply newer metadata without losing the imported track.

Files must be UTF-8 and at most 8 MiB. JSON supports up to 100 playlists and 20,000 track or exclusion entries per file. The importer validates IDs, versions, fields and public links. M3U8 accepts HTTPS YouTube links or video IDs, keeps the first occurrence of a duplicate, and creates a manual playlist.

## Channel indexing

**yt-dlp** is the default. It reads public channel metadata without a YouTube API key or browser session cookies. libmpv buffers media separately for playback.

The default limit is 200 entries per channel section. You can also choose 50, 1,000 or all entries. Indexing scans uploads and optionally the streams section. The full rescan removes the limit. Shorts have no separate indexing pass. Both modes compare YouTube IDs with the local library and count only newly found tracks. Hidden tracks stay hidden. The indexer revisits live and upcoming streams, missing dates and metadata near expiry as needed. Canceling stops the helper and keeps completed work. Hiding still. in the tray lets indexing continue.

For keyless indexing, YouTube sometimes supplies approximate publication dates. The player uses the source order to break ties. YouTube channel metadata expires after 30 days and is replenished on refresh. Favorites, playback positions, playlist references and imports are stored separately.

To use the **YouTube Data API** instead, select it in Settings and enter your own YouTube Data API v3 key. Windows DPAPI encrypts the saved key for your Windows account. The player uses it only in API mode. That mode applies the upload limit per channel and makes a separate live-stream search, which uses additional API quota. If the stream search fails, regular uploads can still be indexed.

## Build and test

The Windows build uses Rust for `x86_64-pc-windows-gnu`, MinGW-w64 with `gcc` and `windres`, and the Windows SDK shader compiler `fxc.exe`. Put the GNU tools on `PATH` and set `GPUI_FXC_PATH` to the full path of `fxc.exe`. A short source path is helpful with MinGW.

Run these commands from the directory containing `Cargo.toml`.

```powershell
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo test --locked --lib --no-default-features
cargo build --locked --release --target x86_64-pc-windows-gnu
```

The executable is written to `target/x86_64-pc-windows-gnu/release`. Put the `lib` folder from the Windows release next to the executable. During development, `STILL_YT_DLP`, `STILL_MPV` and `STILL_DENO` can point to the respective files by absolute path.

The release bundles yt-dlp `2026.10.26`, Deno `2.9.8` and libmpv build `20261111` (mpv `bcde6b93c`). Source and license information for these components is available from the upstream projects. [yt-dlp](https://github.com/yt-dlp/yt-dlp/tree/2026.10.26) · [Deno](https://github.com/denoland/deno/tree/v2.9.8) · [mpv](https://github.com/mpv-player/mpv/tree/bcde6b93c)

To publish an update, tag the source `v<version>` and attach the tested `release.zip` to a stable GitHub Release. The archive must contain the executable and the three files in `lib` under `LoFi-Radioplayer_<version>/`. The tag, directory and executable versions must agree. The player checks the release marked **Latest**.

### Source layout

| Files | Purpose |
| --- | --- |
| `src/native_ui.rs`, `src/native_input.rs` | GPUI views and native text input. |
| `src/desktop.rs`, `src/tray_hover.rs`, `src/native_tray_menu.rs` | Windows shell, tray placement, native menu colors and single-instance activation. |
| `src/player.rs` | libmpv worker and playback state. |
| `src/app.rs`, `src/native_worker.rs` | Background indexing, persistence and work shared by the views. |
| `src/store.rs`, `src/model.rs` | SQLite storage, migrations and library models. |
| `src/domain.rs`, `src/playlist_io.rs` | Filtering, queues and portable playlists. |
| `src/yt_dlp.rs`, `src/youtube.rs`, `src/secret.rs` | Metadata, the optional API and Windows credential protection. |
| `src/updates.rs`, `src/update.ps1` | Release checks, package verification, installation and recovery. |
| `channels.json` | Built-in channel sources. |

GPUI 0.2.2 uses its DXGI rendering mode for this process (`GPUI_DISABLE_DIRECT_COMPOSITION=1`) so the native libmpv video surface stays visible. [Microsoft’s DirectComposition documentation](https://learn.microsoft.com/en-us/windows/win32/api/dcomp/nf-dcomp-idcompositiondevice-createtargetforhwnd)

The still. source code is available under the [Apache License 2.0](LICENSE).
