//! Public stable releases. Network and package verification never run on the UI thread.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    ffi::OsString,
    fs::File,
    io::Write,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_ZIP: u64 = 512 * 1024 * 1024;
const SCRIPT: &str = include_str!("update.ps1");

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Package {
    pub version: String,
    url: String,
    digest: String,
    size: u64,
}

fn version(value: &str) -> Result<[u32; 3]> {
    let mut parts = value.split('.');
    let mut result = [0; 3];
    for number in &mut result {
        let part = parts.next().context("Incomplete version number.")?;
        *number = part.parse().context("Invalid version number.")?;
        ensure!(part == number.to_string(), "Invalid version number.");
    }
    ensure!(parts.next().is_none(), "Invalid version number.");
    Ok(result)
}

impl GithubRelease {
    fn newer(self, installed: &str) -> Result<Option<Package>> {
        if self.draft || self.prerelease {
            return Ok(None);
        }
        let next = self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name);
        if version(next)? <= version(installed)? {
            return Ok(None);
        }
        let mut assets = self.assets.into_iter().filter(|a| a.name == "release.zip");
        let asset = assets.next().context("The GitHub release is missing release.zip.")?;
        let url = format!(
            "{REPOSITORY}/releases/download/{}/release.zip",
            self.tag_name
        );
        ensure!(
            assets.next().is_none()
                && asset.state == "uploaded"
                && asset.browser_download_url == url,
            "The release must contain one matching Windows package."
        );
        ensure!((1..=MAX_ZIP).contains(&asset.size), "Invalid package size.");
        let digest = asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|d| d.len() == 64 && d.bytes().all(|c| c.is_ascii_hexdigit()))
            .context("GitHub did not provide a valid SHA-256 checksum.")?;
        Ok(Some(Package {
            version: next.into(),
            url,
            digest: digest.into(),
            size: asset.size,
        }))
    }
}

fn client() -> Result<reqwest::Client> {
    use reqwest::redirect::Policy;
    Ok(reqwest::Client::builder()
        .user_agent(concat!("still-radio/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(8))
        .redirect(Policy::custom(|attempt| {
            let host = attempt.url().host_str().unwrap_or_default();
            if attempt.previous().len() < 5
                && attempt.url().scheme() == "https"
                && (host == "github.com"
                    || host == "api.github.com"
                    || host.ends_with(".githubusercontent.com"))
            {
                attempt.follow()
            } else {
                attempt.error("Unexpected GitHub redirect.")
            }
        }))
        .build()?)
}

async fn latest() -> Result<Option<Package>> {
    let slug = REPOSITORY
        .strip_prefix("https://github.com/")
        .context("Invalid GitHub repository URL.")?;
    let response = client()?
        .get(format!(
            "https://api.github.com/repos/{slug}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(18))
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("GitHub is currently unreachable."))?;
    match response.status().as_u16() {
        200 => response
            .json::<GithubRelease>()
            .await
            .context("Invalid response from GitHub.")?
            .newer(VERSION),
        404 => bail!("No stable release is available on GitHub yet."),
        403 | 429 => bail!("GitHub is limiting requests. Try again later."),
        status => bail!("GitHub returned HTTP {status}."),
    }
}

fn helper(mode: &str, install: &Path) -> Result<Command> {
    let mut system = [0u16; 512];
    let length = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            system.as_mut_ptr(),
            system.len() as u32,
        )
    } as usize;
    ensure!(
        length > 0 && length < system.len(),
        "The Windows system folder is unavailable."
    );
    let shell = PathBuf::from(OsString::from_wide(&system[..length]))
        .join(r"WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(shell);
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            SCRIPT,
        ])
        .env("STILL_UPDATE_MODE", mode)
        .env("STILL_UPDATE_ROOT", install)
        .current_dir(install)
        .stdin(Stdio::null())
        .creation_flags(0x0800_0000);
    Ok(command)
}

fn checked(command: &mut Command) -> Result<()> {
    let output = command
        .output()
        .context("Could not start the Windows update helper.")?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        bail!("Update failed: {}", detail.trim());
    }
    Ok(())
}

fn install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    ensure!(
        exe.file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("still-radio.exe")),
        "To update, start still-radio.exe from the extracted release."
    );
    Ok(exe.parent().context("The program folder is missing.")?.to_owned())
}

/// A pending transaction is recovered before SQLite, the player or its DLLs are opened.
pub(crate) fn recover() -> Result<()> {
    let exe = std::env::current_exe()?;
    let Some(root) = exe.parent() else {
        return Ok(());
    };
    if root.join(".still-update.pending").try_exists()? {
        checked(&mut helper("recover", root)?)?;
    }
    Ok(())
}

async fn prepare(package: Package) -> Result<TempDir> {
    let root = install_dir()?;
    let stage = tempfile::Builder::new()
        .prefix(".still-update-")
        .tempdir_in(&root)
        .context("The program folder is read-only.")?;
    let mut response = client()?
        .get(&package.url)
        .timeout(Duration::from_secs(360))
        .send()
        .await?
        .error_for_status()?;
    let zip = stage.path().join("release.zip");
    let mut file = File::create_new(&zip)?;
    let mut bytes = 0u64;
    while let Some(chunk) = response.chunk().await? {
        bytes += chunk.len() as u64;
        ensure!(
            bytes <= package.size,
            "The download exceeds the size reported by GitHub."
        );
        file.write_all(&chunk)?;
    }
    ensure!(bytes == package.size, "The download is incomplete.");
    file.sync_all()?;
    drop(file);
    checked(
        helper("verify", &root)?
            .env("STILL_UPDATE_STAGE", stage.path())
            .env("STILL_UPDATE_VERSION", &package.version)
            .env("STILL_UPDATE_DIGEST", &package.digest),
    )?;
    Ok(stage)
}

pub(crate) enum Status {
    Idle,
    Checking,
    Current,
    Available(Package),
    Downloading,
    Ready(TempDir),
    Failed(String),
}

pub(crate) struct Updates {
    pub status: Status,
    pending: Option<mpsc::Receiver<Result<Status, String>>>,
    next_check: Instant,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            status: Status::Idle,
            pending: None,
            next_check: Instant::now(),
        }
    }
}

impl Updates {
    fn run(
        &mut self,
        pending: Status,
        work: impl Future<Output = Result<Status>> + Send + 'static,
    ) {
        let (send, receive) = mpsc::channel();
        self.pending = Some(receive);
        self.status = pending;
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| rt.block_on(work));
            let _ = send.send(result.map_err(|e| format!("{e:#}")));
        });
    }

    pub fn check(&mut self) {
        if self.pending.is_some() || matches!(self.status, Status::Ready(_)) {
            return;
        }
        self.next_check = Instant::now() + Duration::from_secs(24 * 3600);
        self.run(Status::Checking, async {
            Ok(latest().await?.map_or(Status::Current, Status::Available))
        });
    }

    pub fn download(&mut self) {
        if let Status::Available(package) = &self.status {
            let package = package.clone();
            self.run(Status::Downloading, async {
                Ok(Status::Ready(prepare(package).await?))
            });
        }
    }

    /// Only explicit installation hands off the verified directory. Dropping it earlier cleans partial downloads.
    pub fn launch(&mut self) -> Result<()> {
        let Status::Ready(stage) = &self.status else {
            bail!("No update is ready to install.")
        };
        helper("install", &install_dir()?)?
            .env("STILL_UPDATE_STAGE", stage.path())
            .env("STILL_UPDATE_PID", std::process::id().to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if let Status::Ready(stage) = std::mem::replace(&mut self.status, Status::Idle) {
            let _ = stage.keep();
        }
        Ok(())
    }

    pub fn tick(&mut self) -> bool {
        if let Some(rx) = &self.pending {
            self.status = match rx.try_recv() {
                Ok(Ok(status)) => status,
                Ok(Err(message)) => Status::Failed(message),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Status::Failed("The update check was interrupted.".into())
                }
                Err(mpsc::TryRecvError::Empty) => return false,
            };
            self.pending = None;
            return true;
        }
        if Instant::now() >= self.next_check && !matches!(self.status, Status::Ready(_)) {
            self.check();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> GithubRelease {
        GithubRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: "release.zip".into(),
                state: "uploaded".into(),
                size: 10,
                digest: Some(format!("sha256:{}", "ab".repeat(32))),
                browser_download_url: format!("{REPOSITORY}/releases/download/{tag}/release.zip"),
            }],
        }
    }

    #[test]
    fn stable_versions_compare_numerically_without_downgrades() {
        assert!(release("v0.0.13").newer("0.0.12").unwrap().is_some());
        assert!(release("v0.0.13").newer("0.0.13").unwrap().is_none());
        assert!(release("v0.0.12").newer("0.0.9").unwrap().is_some());
        assert!(release("0.1.0").newer("0.0.99").unwrap().is_some());
        assert!(release("v0.0.11").newer("0.0.12").unwrap().is_none());
        assert!(release("v0.0.12").newer("0.0.12").unwrap().is_none());
        let mut preview = release("v0.0.13-beta.1");
        preview.prerelease = true;
        assert!(preview.newer("0.0.12").unwrap().is_none());
        for invalid in ["0.0", "00.1.2", "0.0.13/extra", "0.2.0.1"] {
            assert!(version(invalid).is_err());
        }
    }

    #[test]
    fn accepts_only_the_uploaded_package_from_the_selected_release_with_its_digest() {
        for field in ["url", "digest", "size", "name", "state"] {
            let mut item = release("v1.0.0");
            let asset = &mut item.assets[0];
            match field {
                "url" => asset.browser_download_url.push_str("?other"),
                "digest" => asset.digest = None,
                "size" => asset.size = MAX_ZIP + 1,
                "name" => asset.name = "source.zip".into(),
                _ => asset.state = "open".into(),
            }
            assert!(item.newer("0.0.12").is_err());
        }
    }
}
