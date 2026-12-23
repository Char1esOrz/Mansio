//! Stable updates. Only the signed version, size and digest select a download.
//! Network and archive work happens off the UI thread.
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::{AppContext, Context, PromptButton, PromptLevel, Window};
use ring::{digest, signature};
use semver::Version;
use serde::Deserialize;
use tempfile::TempDir;

use crate::{l10n::t, settings, workspace::Workspace};

const RELEASES: &str = "https://github.com/Char1esOrz/Mansio/releases";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x86_64"
};
const KEY: &str = include_str!("../../../assets/update-public.pem");

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct Release {
    version: String,
    notes: String,
    packages: BTreeMap<String, Package>,
}

#[derive(Deserialize)]
struct Package {
    size: u64,
    sha256: String,
}

fn verify(bytes: &[u8], public: &[u8], current: &str) -> Result<Option<Release>> {
    let envelope: Envelope = serde_json::from_slice(bytes)?;
    signature::UnparsedPublicKey::new(&signature::ED25519, public)
        .verify(
            envelope.payload.as_bytes(),
            &STANDARD.decode(envelope.signature)?,
        )
        .map_err(|_| anyhow::anyhow!("update signature mismatch"))?;
    let release: Release = serde_json::from_str(&envelope.payload)?;
    let version = Version::parse(&release.version)?;
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "not stable"
    );
    if version <= Version::parse(current)? {
        return Ok(None);
    }
    let package = release.packages.get(ARCH).context("missing architecture")?;
    ensure!(
        (1..=256 * 1024 * 1024).contains(&package.size),
        "unexpected size"
    );
    Ok(Some(release))
}

fn fetch(url: &str, path: &Path, limit: u64) -> Result<()> {
    let status = Command::new("/usr/bin/curl")
        .args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "10",
            "--max-time",
            if limit <= 262144 { "25" } else { "300" },
            "--max-filesize",
            &limit.to_string(),
            "-o",
        ])
        .arg(path)
        .arg(url)
        .status()?;
    ensure!(
        status.success() && fs::metadata(path)?.len() <= limit,
        "download failed"
    );
    Ok(())
}

fn check() -> Result<Option<Release>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("manifest");
    fetch(
        &format!("{RELEASES}/latest/download/Mansio-update.json"),
        &path,
        262144,
    )?;
    signed_release(&fs::read(path)?, CURRENT)
}

fn signed_release(bytes: &[u8], current: &str) -> Result<Option<Release>> {
    // Ed25519 SubjectPublicKeyInfo ends with the raw 32-byte public key.
    let der = STANDARD.decode(KEY.lines().nth(1).context("missing key")?)?;
    ensure!(der.len() == 44, "invalid public key");
    verify(bytes, &der[12..], current)
}

struct Staged {
    installed: PathBuf,
    directory: TempDir,
}

fn installed_app() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let app = exe.ancestors().nth(3).context("not bundled")?;
    ensure!(
        app.ends_with("Mansio.app")
            && exe == app.join("Contents/MacOS/mansio")
            && !app.starts_with("/Volumes")
            && !app
                .components()
                .any(|part| part.as_os_str() == "AppTranslocation"),
        "install Mansio.app first"
    );
    Ok(app.to_owned())
}

fn stage(release: Release) -> Result<Staged> {
    let installed = installed_app()?;
    let directory = tempfile::Builder::new()
        .prefix(".mansio-update-")
        .tempdir_in(installed.parent().context("missing parent")?)?;
    let zip = directory.path().join("update.zip");
    let version = &release.version;
    let package = &release.packages[ARCH];
    fetch(
        &format!("{RELEASES}/download/v{version}/Mansio-{version}-macos-{ARCH}.zip"),
        &zip,
        package.size,
    )?;
    unpack(&zip, directory.path(), package, version)?;
    Ok(Staged {
        installed,
        directory,
    })
}

fn unpack(zip: &Path, dir: &Path, package: &Package, version: &str) -> Result<()> {
    ensure!(fs::metadata(zip)?.len() == package.size, "incomplete ZIP");
    let hash = digest::digest(&digest::SHA256, &fs::read(zip)?);
    let hex: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    ensure!(hex == package.sha256, "checksum mismatch");
    ensure!(
        Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(zip)
            .arg(dir)
            .status()?
            .success(),
        "extraction failed"
    );
    let app = dir.join("Mansio.app");
    ensure!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app)
            .status()?
            .success(),
        "invalid bundle"
    );
    for (key, value) in [
        ("CFBundleIdentifier", "dev.mansio.Mansio"),
        ("MansioVersion", version),
    ] {
        let out = Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw"])
            .arg(app.join("Contents/Info.plist"))
            .output()?;
        ensure!(
            out.status.success() && std::str::from_utf8(&out.stdout)?.trim() == value,
            "wrong bundle"
        );
    }
    ensure!(
        Command::new("/usr/bin/lipo")
            .arg(app.join("Contents/MacOS/mansio"))
            .args(["-verify_arch", ARCH])
            .status()?
            .success(),
        "wrong architecture"
    );
    Ok(())
}

fn swap(a: &Path, b: &Path) -> Result<()> {
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both paths are live NUL-terminated strings on the same filesystem.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

impl Staged {
    fn install(self, launch: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let staged = self.directory.path().join("Mansio.app");
        swap(&self.installed, &staged)?;
        if let Err(error) = launch(&self.installed) {
            if swap(&self.installed, &staged).is_err() {
                // Preserve the old bundle even if the filesystem stops accepting writes.
                let _ = self.directory.keep();
            }
            return Err(error);
        }
        Ok(())
    }
}

fn launch(path: &Path) -> Result<()> {
    ensure!(
        Command::new("/usr/bin/open")
            .arg("-n")
            .arg(path)
            .status()?
            .success(),
        "launch failed"
    );
    Ok(())
}

fn due(now: u64, last: u64) -> bool {
    last == 0 || now < last || now - last >= 86400
}

impl Workspace {
    pub(crate) fn check_updates(
        &mut self,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        if !manual
            && (!due(now, settings::get(cx).last_update_check)
                || std::env::var_os("MANSIO_DATA_DIR").is_some())
        {
            return;
        }
        if self.updating {
            if manual {
                self.show_notice(t!(cx, "update-busy"), false, cx);
            }
            return;
        }
        self.updating = true;
        settings::update(cx, |s| s.last_update_check = now);
        if manual {
            self.show_notice(t!(cx, "update-checking"), false, cx);
        }
        let task = cx.background_spawn(async { check() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.updating = false;
                if !manual && !settings::get(cx).check_updates {
                    return;
                }
                match result {
                    Ok(Some(release)) => this.offer_update(release, window, cx),
                    Ok(None) if manual => {
                        this.show_notice(t!(cx, "update-current", version = CURRENT), false, cx)
                    }
                    Err(_) if manual => this.update_error(window, cx),
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn update_error(&self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &t!(cx, "update-failed"),
            Some(&t!(cx, "update-help")),
            &[
                PromptButton::ok(t!(cx, "update-releases")),
                PromptButton::cancel(t!(cx, "action-close")),
            ],
            cx,
        );
        cx.spawn(async move |_, cx| {
            if answer.await == Ok(0) {
                cx.update(|cx| cx.open_url(&format!("{RELEASES}/latest")));
            }
        })
        .detach();
    }

    fn offer_update(&mut self, release: Release, window: &mut Window, cx: &mut Context<Self>) {
        self.updating = true;
        let title = t!(cx, "update-found", version = release.version.clone());
        let size = release.packages[ARCH].size as f64 / 1_000_000.;
        let notes: String = release.notes.chars().take(600).collect();
        let detail = format!(
            "Mansio {CURRENT} → {}  ·  {ARCH}  ·  {size:.1} MB\n\n{notes}",
            release.version
        );
        let answer = window.prompt(
            PromptLevel::Info,
            &title,
            Some(&detail),
            &[
                PromptButton::ok(t!(cx, "update-download")),
                PromptButton::cancel(t!(cx, "action-cancel")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                let _ = this.update(cx, |this, _| this.updating = false);
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.show_notice(t!(cx, "update-downloading"), false, cx)
            });
            let result = cx
                .background_executor()
                .spawn(async move { stage(release) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.updating = false;
                match result {
                    Ok(staged) => this.restart_update(staged, window, cx),
                    Err(_) => this.update_error(window, cx),
                }
            });
        })
        .detach();
    }

    fn restart_update(&mut self, staged: Staged, window: &mut Window, cx: &mut Context<Self>) {
        self.updating = true;
        let warned = self.has_working_tabs();
        let detail = if warned {
            format!(
                "{}\n{}",
                t!(cx, "confirm-quit-detail"),
                t!(cx, "update-restart-detail")
            )
        } else {
            t!(cx, "update-restart-detail")
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &t!(cx, "update-ready"),
            Some(&detail),
            &[
                PromptButton::ok(t!(cx, "update-install")),
                PromptButton::cancel(t!(cx, "action-cancel")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let approved = answer.await == Ok(0);
            let _ = this.update_in(cx, |this, window, cx| {
                this.updating = false;
                if !approved {
                    return;
                }
                if !warned && this.has_working_tabs() {
                    this.restart_update(staged, window, cx);
                    return;
                }
                let place = settings::SavedWindow::of(window, cx);
                settings::update(cx, |s| s.window = Some(place));
                this.save_tabs(cx);
                if staged.install(launch).is_ok() {
                    cx.quit();
                } else {
                    this.update_error(window, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    #[test]
    fn checks_daily_and_recovers_from_clock_changes() {
        assert!(due(10, 0));
        assert!(!due(86400, 1));
        assert!(due(86401, 1));
        assert!(due(100, 200));
    }

    #[test]
    fn verifies_before_accepting_a_newer_stable_release() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
        let make = |version: &str, arch: &str| {
            let payload = json!({"version":version,"notes":"Notes","packages":{(arch):{"size":50,"sha256":"test"}}}).to_string();
            let signature = STANDARD.encode(key.sign(payload.as_bytes()));
            json!({"payload":payload,"signature":signature}).to_string()
        };
        let read = |s: &str| verify(s.as_bytes(), key.public_key().as_ref(), "1.9.0");
        let valid = make("1.10.0", ARCH);
        assert!(read(&valid).unwrap().is_some());
        assert!(read(&make("1.9.0", ARCH)).unwrap().is_none());
        assert!(read(&make("1.8.0", ARCH)).unwrap().is_none());
        assert!(read(&make("2.0.0-rc.1", ARCH)).is_err());
        assert!(read(&make("2.0.0", "other")).is_err());
        assert!(read(&valid.replace("Notes", "Modified")).is_err());
        assert!(verify(valid.as_bytes(), &[0; 32], "1.9.0").is_err());
    }

    #[test]
    fn replaces_a_copy_and_restores_it_on_launch_failure() -> Result<()> {
        let root = tempfile::tempdir()?;
        let installed = root.path().join("Mansio.app");
        fs::create_dir(&installed)?;
        fs::write(installed.join("version"), "old")?;
        for fail in [true, false] {
            let directory = tempfile::tempdir_in(root.path())?;
            let candidate = directory.path().join("Mansio.app");
            fs::create_dir(&candidate)?;
            fs::write(candidate.join("version"), "new")?;
            let staged = Staged {
                installed: installed.clone(),
                directory,
            };
            let result = staged.install(|app| {
                assert_eq!(fs::read_to_string(app.join("version"))?, "new");
                ensure!(!fail, "simulated launch failure");
                Ok(())
            });
            assert_eq!(result.is_err(), fail);
            assert_eq!(
                fs::read_to_string(installed.join("version"))?,
                if fail { "old" } else { "new" }
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_corrupt_archive_before_extraction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("update.zip");
        fs::write(&path, b"bad")?;
        let package = Package {
            size: 3,
            sha256: "0".repeat(64),
        };
        assert_eq!(
            unpack(&path, dir.path(), &package, CURRENT)
                .unwrap_err()
                .to_string(),
            "checksum mismatch"
        );
        Ok(())
    }

    #[test]
    #[ignore = "run after signing a release in dist/"]
    fn signed_distribution() -> Result<()> {
        let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist");
        let data = fs::read(dist.join("Mansio-update.json"))?;
        let release = signed_release(&data, "0.0.0")?.context("no release")?;
        assert_eq!(release.version, CURRENT);
        assert!(signed_release(&data, CURRENT)?.is_none());
        let root = tempfile::tempdir()?;
        let dir = tempfile::tempdir_in(root.path())?;
        unpack(
            &dist.join(format!("Mansio-{CURRENT}-macos-{ARCH}.zip")),
            dir.path(),
            &release.packages[ARCH],
            CURRENT,
        )?;
        let installed = root.path().join("Mansio.app");
        fs::create_dir(&installed)?;
        let staged = Staged {
            installed,
            directory: dir,
        };
        staged.install(|p| {
            ensure!(p.join("Contents/MacOS/mansio").is_file());
            Ok(())
        })
    }

    #[test]
    #[ignore = "network smoke test immediately after publishing"]
    fn current_public_feed() -> Result<()> {
        assert!(check()?.is_none());
        Ok(())
    }
}
