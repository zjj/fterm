use crate::{about::REPOSITORY_URL, settings};
use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::Deserialize;
use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use warpui::{AppContext, Entity, ModelContext, ModelHandle, SingletonEntity, r#async::Timer};

const RELEASE_API: &str = "https://api.github.com/repos/zjj/fterm/releases/latest";
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RELEASE_BYTES: usize = 1024 * 1024;

#[derive(Default)]
pub(super) enum Status {
    #[default]
    Idle,
    Checking,
    Current,
    NoPackage(Version),
    Available {
        version: Version,
        url: String,
    },
    Failed(String),
}

pub(super) struct Checker {
    automatic: bool,
    timer_pending: bool,
    last_attempt: Option<SystemTime>,
    path: PathBuf,
    pub(super) status: Status,
}

impl Entity for Checker {
    type Event = ();
}
impl SingletonEntity for Checker {}

pub(super) fn install(ctx: &mut AppContext, store: &ModelHandle<settings::Store>, path: PathBuf) {
    let automatic = store.as_ref(ctx).prefs.auto_check_updates;
    let last_attempt = match read_last_attempt(&path) {
        Ok(last_attempt) => last_attempt,
        Err(err) => {
            eprintln!(
                "Cannot read update check time from {}: {err:#}",
                path.display()
            );
            None
        }
    };
    let checker = ctx.add_singleton_model::<Checker, _>(move |ctx| {
        ctx.subscribe_to_model(store, |checker, _, prefs, ctx| {
            if checker.automatic != prefs.auto_check_updates {
                checker.automatic = prefs.auto_check_updates;
                checker.schedule(ctx);
            }
        });
        Checker {
            automatic,
            timer_pending: false,
            last_attempt,
            path,
            status: Status::Idle,
        }
    });
    checker.update(ctx, Checker::schedule);
}

fn read_last_attempt(path: &Path) -> Result<Option<SystemTime>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

impl Checker {
    fn automatic_delay(&self, now: SystemTime) -> Option<Duration> {
        (self.automatic && !matches!(self.status, Status::Checking)).then(|| {
            self.last_attempt.map_or(Duration::ZERO, |last| {
                // A clock that moved backwards must not make the next check due early.
                CHECK_INTERVAL.saturating_sub(now.duration_since(last).unwrap_or_default())
            })
        })
    }

    fn schedule(&mut self, ctx: &mut ModelContext<Self>) {
        match self.automatic_delay(SystemTime::now()) {
            Some(delay) if delay.is_zero() => self.check(false, ctx),
            Some(delay) if !self.timer_pending => {
                self.timer_pending = true;
                ctx.spawn(Timer::after(delay), |checker, _, ctx| {
                    checker.timer_pending = false;
                    checker.schedule(ctx);
                });
            }
            _ => {}
        }
    }

    pub(super) fn check_now(&mut self, ctx: &mut ModelContext<Self>) {
        self.check(true, ctx);
    }

    fn check(&mut self, manual: bool, ctx: &mut ModelContext<Self>) {
        if matches!(self.status, Status::Checking) {
            return;
        }
        let attempted_at = SystemTime::now();
        self.last_attempt = Some(attempted_at);
        self.status = Status::Checking;
        ctx.notify();
        let path = self.path.clone();
        ctx.spawn(
            async move {
                // Record even failed automatic attempts so a restart cannot bypass the throttle.
                if let Err(err) = settings::save_json(&attempted_at, &path)
                    .with_context(|| format!("Cannot save update check time to {}", path.display()))
                {
                    if !manual {
                        return Err(err);
                    }
                    eprintln!("{err:#}");
                }
                check_github().await
            },
            |checker, result, ctx| {
                checker.status = match result {
                    Ok(status) => status,
                    Err(err) => {
                        eprintln!("Cannot check for updates: {err:#}");
                        Status::Failed(format!("{err:#}"))
                    }
                };
                ctx.notify();
                checker.schedule(ctx);
            },
        );
    }
}

async fn check_github() -> Result<Status> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(REQUEST_TIMEOUT)
        .user_agent(env!("CARGO_PKG_NAME"))
        .build()
        .context("Cannot initialize HTTPS client")?;
    let mut response = client
        .get(RELEASE_API)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2026-03-10")
        .send()
        .await
        .context("Cannot reach GitHub")?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "GitHub returned HTTP {}",
        response.status()
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("Cannot read GitHub response")?
    {
        ensure!(
            chunk.len() <= MAX_RELEASE_BYTES - bytes.len(),
            "GitHub release response is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    let release: Release =
        serde_json::from_slice(&bytes).context("Invalid GitHub release response")?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).context("Invalid app version")?;
    release.evaluate(&current, env::consts::OS, env::consts::ARCH)
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
}

impl Release {
    fn evaluate(&self, current: &Version, os: &str, arch: &str) -> Result<Status> {
        let tag = &self.tag_name;
        let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
            .context("GitHub returned an invalid release tag")?;
        ensure!(
            !self.draft && !self.prerelease && version.pre.is_empty(),
            "GitHub did not return a published stable release"
        );
        if !version.cmp_precedence(current).is_gt() {
            return Ok(Status::Current);
        }
        let (package_arch, extension) = match (os, arch) {
            ("macos", "aarch64") => ("arm64", "dmg"),
            ("macos", arch) => (arch, "dmg"),
            ("linux", arch) => (arch, "tar.gz"),
            _ => return Ok(Status::NoPackage(version)),
        };
        let name = format!(
            "{}-{version}-{os}-{package_arch}.{extension}",
            env!("CARGO_PKG_NAME")
        );
        if !self
            .assets
            .iter()
            .any(|asset| asset.name == name && asset.state == "uploaded")
        {
            return Ok(Status::NoPackage(version));
        }
        Ok(Status::Available {
            version,
            url: format!("{REPOSITORY_URL}/releases/tag/{tag}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires access to the public GitHub Releases API"]
    fn checks_the_live_release_without_authentication() {
        let executor = warpui::r#async::executor::Background::new(1, |_| "update-test".into());
        let (tx, rx) = std::sync::mpsc::channel();
        executor.spawn(async move {
            tx.send(check_github().await).unwrap();
        });
        let status = rx
            .recv_timeout(REQUEST_TIMEOUT + Duration::from_secs(2))
            .expect("GitHub check did not finish")
            .expect("GitHub check failed");
        assert!(matches!(
            status,
            Status::Current | Status::Available { .. } | Status::NoPackage(_)
        ));
    }

    #[test]
    fn automatic_checks_require_opt_in_and_use_the_persisted_daily_interval() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("last-update-check.json");
        let start = SystemTime::now();
        let mut checker = Checker {
            automatic: false,
            timer_pending: false,
            last_attempt: read_last_attempt(&path).unwrap(),
            path,
            status: Status::Idle,
        };
        assert_eq!(checker.automatic_delay(start), None);
        checker.automatic = true;
        assert_eq!(checker.automatic_delay(start), Some(Duration::ZERO));
        settings::save_json(&start, &checker.path).unwrap();
        checker.last_attempt = read_last_attempt(&checker.path).unwrap();
        let due = start + CHECK_INTERVAL;
        let tick = Duration::from_millis(1);
        assert_eq!(checker.automatic_delay(due - tick), Some(tick));
        assert_eq!(checker.automatic_delay(due), Some(Duration::ZERO));
        checker.status = Status::Checking;
        assert_eq!(checker.automatic_delay(due), None);
        checker.status = Status::Failed("offline".into());
        assert_eq!(checker.automatic_delay(start), Some(CHECK_INTERVAL));
    }

    #[test]
    fn newer_stable_release_requires_an_uploaded_package_for_this_build() {
        let mut release: Release = serde_json::from_str(
            r#"{
                "tag_name":"v0.6.10", "draft":false, "prerelease":false,
                "assets":[
                    {"name":"fterm-0.6.10-macos-arm64.dmg","state":"uploaded"},
                    {"name":"fterm-0.6.10-linux-x86_64.tar.gz","state":"open"}
                ]
            }"#,
        )
        .unwrap();
        let current = Version::new(0, 6, 2);
        match release.evaluate(&current, "macos", "aarch64").unwrap() {
            Status::Available { version, url } => {
                assert_eq!(version, Version::new(0, 6, 10));
                assert_eq!(url, "https://github.com/zjj/fterm/releases/tag/v0.6.10");
            }
            _ => panic!("expected a matching macOS release"),
        }
        assert!(matches!(
            release.evaluate(&current, "linux", "x86_64").unwrap(),
            Status::NoPackage(_)
        ));
        release.assets[1].state = "uploaded".into();
        assert!(matches!(
            release.evaluate(&current, "linux", "x86_64").unwrap(),
            Status::Available { .. }
        ));
        assert!(matches!(
            release.evaluate(&current, "linux", "aarch64").unwrap(),
            Status::NoPackage(_)
        ));
    }

    #[test]
    fn equal_or_older_releases_are_current_but_invalid_releases_are_errors() {
        let mut release = Release {
            tag_name: "0.6.2+build.2".into(),
            draft: false,
            prerelease: false,
            assets: Vec::new(),
        };
        let current = Version::new(0, 6, 2);
        assert!(matches!(
            release.evaluate(&current, "macos", "aarch64").unwrap(),
            Status::Current
        ));
        release.tag_name = "0.6.1".into();
        assert!(matches!(
            release.evaluate(&current, "macos", "aarch64").unwrap(),
            Status::Current
        ));
        for tag in ["nightly", "0.7.0-beta.1"] {
            release.tag_name = tag.into();
            assert!(release.evaluate(&current, "macos", "aarch64").is_err());
        }
        release.tag_name = "0.7.0".into();
        release.draft = true;
        assert!(release.evaluate(&current, "macos", "aarch64").is_err());
    }
}
