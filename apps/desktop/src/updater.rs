//! In-app updates for Hermes Rune (`rune-update` + GitHub Releases `latest.json`).
//!
//! Release builds embed a stable channel and an Ed25519 public key. The updater checks the
//! GitHub Releases feed after launch and every six hours, downloads and verifies the
//! `linux-x64-zst` payload in the background, and offers a restart once it is staged.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::Waker;
use rune_update::apply::ApplyHostConfig;
use rune_update::config::UpdaterConfig;
use rune_update::feed::GitHubReleasesFeed;
use rune_update::hooks::{HandoffKind, UpdateHooks};
use rune_update::machine::View;
use rune_update::model::BuildChannel;
use rune_update::service::{
    Answer, MakePlatform, QuitDecision, QuitRequester, Snapshot, Ticket, UpdaterService,
};
use rune_update::store::FileUpdateStore;
use rune_update::transport::UreqTransport;
use rune_update::trust::{SignatureMode, TrustPolicy};

use crate::state::State;

pub const APP_NAME: &str = "Hermes Rune";
pub const APP_SLUG: &str = "hermes-rune";
pub const BUNDLE_ID: &str = "hermes-rune";
pub const ARTIFACT: &str = "desktop";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_REPOSITORY: &str = "wysota/hermes-rune";
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
pub const INITIAL_DELAY: Duration = Duration::from_secs(10);

/// Ed25519 public key embedded in the app to verify signed `latest.json` manifests.
/// The matching private signing key lives outside the repository (and in the
/// `HERMES_RUNE_UPDATE_SIGNING_KEY` release secret).
const SIGNING_PUBLIC_KEY: [u8; 32] = [
    0xcb, 0x45, 0xde, 0x16, 0x8b, 0x42, 0xd0, 0xc1, 0x89, 0xe4, 0x30, 0x36, 0xf4, 0x1f, 0x71, 0xd2,
    0xb7, 0x1f, 0xae, 0x50, 0x42, 0x8f, 0xf6, 0x95, 0x91, 0x69, 0xe9, 0x5d, 0x2e, 0x13, 0xb2, 0x17,
];

pub fn build_channel() -> &'static str {
    match option_env!("HERMES_RUNE_CHANNEL") {
        Some("stable") => "stable",
        Some("dev") => "dev",
        _ => "local",
    }
}

/// The exact banner `rune-update` verifies when staging a new binary.
pub fn version_banner() -> String {
    format!("{APP_SLUG} {VERSION} ({})", build_channel())
}

/// `hermes-rune --version`: the version and release channel this binary was built for.
pub fn print_version_if_asked() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{}", version_banner());
        std::process::exit(0);
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn auto_update_disabled() -> bool {
    env_nonempty("HERMES_RUNE_DISABLE_AUTOUPDATE")
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

fn repository() -> (String, String) {
    let spec = option_env!("HERMES_RUNE_UPDATE_REPO")
        .or(option_env!("HERMES_RUNE_GITHUB_REPOSITORY"))
        .filter(|value| value.contains('/'))
        .unwrap_or(DEFAULT_REPOSITORY);
    let (owner, repo) = spec.split_once('/').unwrap_or(("wysota", "hermes-rune"));
    (owner.to_owned(), repo.to_owned())
}

fn debug_feed_url() -> Option<String> {
    if cfg!(debug_assertions) {
        env_nonempty("HERMES_RUNE_UPDATE_FEED")
    } else {
        None
    }
}

pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("HERMES_RUNE_CONFIG_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join(APP_SLUG));
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".config").join(APP_SLUG))
}

pub fn updates_dir() -> Option<PathBuf> {
    if let Some(cache) = std::env::var_os("XDG_CACHE_HOME")
        && !cache.is_empty()
    {
        return Some(PathBuf::from(cache).join(APP_SLUG).join("updates"));
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".cache")
                .join(APP_SLUG)
                .join("updates")
        })
}

fn feed_channel() -> &'static str {
    match build_channel() {
        "stable" => "stable",
        "dev" => "dev",
        "local" if debug_feed_url().is_some() => "local",
        _ => "stable",
    }
}

fn updater_config(auto_check: bool) -> UpdaterConfig {
    let build_channel = BuildChannel::parse(build_channel());
    let mut config = UpdaterConfig::new(APP_NAME, VERSION)
        .with_channels(build_channel, feed_channel())
        .with_helper_prefix("hermes-rune-update-helper-")
        .with_user_agent(format!("{APP_SLUG}/{VERSION}/{}", feed_channel()));
    config.app_slug = APP_SLUG.to_owned();
    config.bundle_id = BUNDLE_ID.to_owned();
    config.initial_delay = if cfg!(debug_assertions) {
        env_nonempty("HERMES_RUNE_UPDATE_INITIAL_DELAY_MS")
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(INITIAL_DELAY)
    } else {
        INITIAL_DELAY
    };
    config.initial_delay = config.initial_delay.max(Duration::from_millis(1));
    config.check_interval = CHECK_INTERVAL;
    config.auto_check = auto_check;
    config.auto_install_on_ready = false;
    config.install_on_quit = false;
    config.updates_dir = updates_dir();
    config.gui_exe_names = vec![APP_SLUG.to_owned()];
    config.excluded_sibling_binaries = Vec::new();
    config.trust = TrustPolicy {
        ed25519_public_keys: vec![SIGNING_PUBLIC_KEY],
        signature_mode: SignatureMode::Required,
        enforce_monotonic_sequence: true,
        ..TrustPolicy::default()
    };
    config
}

#[cfg(target_os = "linux")]
fn linux_config(
    config: &UpdaterConfig,
    allow_local: bool,
) -> rune_update::linux::LinuxUpdateConfig {
    let linux = rune_update::linux::LinuxUpdateConfig::from_updater(config)
        .with_package_name(APP_SLUG)
        .with_wm_class(BUNDLE_ID)
        .with_url_scheme(APP_SLUG)
        .with_stage_root_prefix(APP_SLUG)
        .with_version_banner_prefix(APP_SLUG)
        .with_forbidden_data_dirs(vec![".hermes".to_owned()])
        .with_legacy_xdg_data_app_dir(format!("{APP_SLUG}-app"))
        .with_allow_local_channel(allow_local);
    linux
}

fn make_feed(config: &UpdaterConfig) -> Arc<dyn rune_update::feed::Feed> {
    if cfg!(debug_assertions)
        && let Some(url) = debug_feed_url()
    {
        return Arc::new(
            rune_update::feed::StaticJsonFeed::new(url).with_expected_identity(
                APP_SLUG,
                ARTIFACT,
                config.feed_channel.clone(),
            ),
        );
    }
    let (owner, repo) = repository();
    Arc::new(GitHubReleasesFeed::latest_download(owner, repo))
}

fn make_platform(
    config: UpdaterConfig,
    allow_local: bool,
) -> Option<Arc<dyn rune_update::platform::Platform>> {
    #[cfg(target_os = "linux")]
    {
        let exe = std::env::current_exe().ok()?;
        let updates = config.updates_dir.clone().or_else(updates_dir)?;
        let store = Arc::new(FileUpdateStore::new(updates.join("store.json")));
        let feed = make_feed(&config);
        let transport = Arc::new(UreqTransport::new());
        let hooks = Arc::new(HermesHooks);
        let linux_cfg = linux_config(&config, allow_local);
        let backend =
            rune_update::linux::Linux::new(&exe, linux_cfg, feed, transport, store, hooks)?;
        Some(Arc::new(backend))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, allow_local);
        None
    }
}

struct HermesHooks;

impl UpdateHooks for HermesHooks {
    fn on_before_handoff(&self, _kind: HandoffKind) {}
}

/// Intercepts `--version`, `--install-linux`, `--uninstall-linux` and `--apply-update` before
/// Rune's tooling parser or GUI start-up.
pub fn run_cli_if_asked() {
    print_version_if_asked();
    #[cfg(target_os = "linux")]
    {
        let allow_local = build_channel() == "local" && debug_feed_url().is_some();
        let config = updater_config(true);
        let linux = linux_config(&config, allow_local);
        rune_update::apply::run_if_asked_with(
            ApplyHostConfig::new(config_dir).with_linux(move || linux),
        );
    }
}

/// Release phase shown in the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdatePhase {
    Disabled,
    Idle,
    Checking,
    Downloading,
    UpToDate,
    Ready,
    DownloadRequired,
    Installing,
    Installed,
    Error,
}

impl UpdatePhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Idle => "Idle",
            Self::Checking => "Checking for updates",
            Self::Downloading => "Downloading update",
            Self::UpToDate => "Up to date",
            Self::Ready => "Update ready",
            Self::DownloadRequired => "Update available",
            Self::Installing => "Installing update",
            Self::Installed => "Update installed",
            Self::Error => "Update error",
        }
    }
}

/// UI-thread snapshot of the updater state.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateStatus {
    pub phase: UpdatePhase,
    pub version: Option<String>,
    pub staging_version: Option<String>,
    pub stage: Option<String>,
    pub progress: Option<f64>,
    pub downloaded: Option<u64>,
    pub total: Option<u64>,
    pub error: Option<String>,
    pub detail: Option<String>,
}

impl Default for UpdateStatus {
    fn default() -> Self {
        Self {
            phase: UpdatePhase::Disabled,
            version: None,
            staging_version: None,
            stage: None,
            progress: None,
            downloaded: None,
            total: None,
            error: None,
            detail: None,
        }
    }
}

impl UpdateStatus {
    fn disabled(detail: &str) -> Self {
        Self {
            phase: UpdatePhase::Disabled,
            detail: Some(detail.to_owned()),
            ..Self::default()
        }
    }

    fn from_snapshot(snapshot: &Snapshot, apply_error: Option<String>) -> Self {
        let (phase, version, error) = match &snapshot.state {
            View::Starting => (UpdatePhase::Idle, None, None),
            View::Disabled => (UpdatePhase::Disabled, None, None),
            View::Idle => (UpdatePhase::Idle, None, None),
            View::Checking => (UpdatePhase::Checking, None, None),
            View::Downloading(version) => (UpdatePhase::Downloading, Some(version.clone()), None),
            View::UpToDate => (UpdatePhase::UpToDate, None, None),
            View::Installed(version) => (UpdatePhase::Installed, Some(version.clone()), None),
            View::Ready(version) => (UpdatePhase::Ready, Some(version.clone()), None),
            View::DownloadRequired(version) => {
                (UpdatePhase::DownloadRequired, Some(version.clone()), None)
            }
            View::Installing(version) => (UpdatePhase::Installing, Some(version.clone()), None),
            View::Error(message) => (UpdatePhase::Error, None, Some(message.clone())),
        };
        let progress = snapshot.progress;
        let (downloaded, total, stage) = progress.map_or((None, None, None), |p| {
            let downloads = p.step.downloads() && p.total > 0;
            (
                downloads.then_some(p.downloaded),
                downloads.then_some(p.total),
                Some(p.step.as_str().to_owned()),
            )
        });
        Self {
            phase,
            version,
            staging_version: snapshot.staging.clone(),
            stage,
            progress: progress.and_then(|p| p.fraction()),
            downloaded,
            total,
            error: error.or(apply_error),
            detail: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.phase,
            UpdatePhase::Checking | UpdatePhase::Downloading | UpdatePhase::Installing
        )
    }

    pub fn can_check(&self) -> bool {
        !matches!(self.phase, UpdatePhase::Disabled)
            && !self.is_busy()
            && !matches!(self.phase, UpdatePhase::Installing | UpdatePhase::Installed)
    }

    pub fn can_install(&self) -> bool {
        matches!(self.phase, UpdatePhase::Ready)
    }
}

struct Running {
    service: Arc<Mutex<UpdaterService>>,
}

/// Host-side updater handle owned by the UI state.
pub struct Updater {
    running: Option<Running>,
    pub status: UpdateStatus,
    pub auto_check: bool,
    pub dismissed_ready: Option<String>,
    check_ticket: Option<Ticket>,
    install_ticket: Option<Ticket>,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            running: None,
            status: UpdateStatus::disabled("Not started"),
            auto_check: true,
            dismissed_ready: None,
            check_ticket: None,
            install_ticket: None,
        }
    }
}

impl Updater {
    pub fn started(&self) -> bool {
        self.running.is_some()
    }

    pub fn set_auto_check_pref(&mut self, enabled: bool) {
        self.auto_check = enabled;
        if let Some(running) = &self.running {
            if let Ok(mut service) = running.service.lock() {
                service.set_auto_check_enabled(enabled);
            }
        }
    }

    /// Starts the background updater when this is a packaged, non-demo, non-headless build.
    pub fn start(
        &mut self,
        handle: Option<rune::AppHandle<State>>,
        _base_waker: Waker,
        demo: bool,
    ) {
        if self.running.is_some() {
            return;
        }
        if demo {
            self.status = UpdateStatus::disabled("Unavailable in demo mode");
            return;
        }
        if rune::is_headless() {
            self.status = UpdateStatus::disabled("Unavailable in headless mode");
            return;
        }
        if auto_update_disabled() {
            self.status = UpdateStatus::disabled("Disabled by environment");
            return;
        }
        let local = build_channel() == "local";
        let allow_local = local && debug_feed_url().is_some();
        if local && !allow_local {
            self.status = UpdateStatus::disabled("Development build");
            return;
        }
        let config = updater_config(self.auto_check);
        let platform_config = config.clone();
        let make: MakePlatform = Box::new(move || make_platform(platform_config, allow_local));
        let quit_requester: Option<QuitRequester> = Some(Arc::new(|_attempt, respond| {
            // The user already pressed "Restart to update"; approve the quit handoff.
            respond(QuitDecision::Approved);
        }));
        let store = config.updates_dir.clone().map(|dir| {
            Arc::new(FileUpdateStore::new(dir.join("store.json")))
                as Arc<dyn rune_update::store::UpdateStore>
        });
        let service = UpdaterService::start(
            &config,
            make,
            store,
            Some(Arc::new(HermesHooks)),
            quit_requester,
            None,
        );
        let service = Arc::new(Mutex::new(service));
        let wake_handle = handle.clone();
        let wake_service = service.clone();
        let updater_waker: Waker = Arc::new(move || {
            let Some(handle) = wake_handle.clone() else {
                return;
            };
            let _ = &wake_service;
            handle.update(|state, tx| {
                let (changed, quit) = state.poll_updater();
                if quit {
                    tx.quit();
                } else if changed {
                    tx.instant();
                }
            });
        });
        if let Ok(service) = service.lock() {
            service.add_waker(updater_waker);
        }
        self.running = Some(Running { service });
        self.status = UpdateStatus {
            phase: UpdatePhase::Idle,
            ..UpdateStatus::default()
        };
        // Drain an immediate `Started` message and avoid losing a race where the worker
        // finished before the waker was attached.
        self.poll();
        if let Some(handle) = handle {
            std::thread::Builder::new()
                .name("hermes-updater-kick".to_owned())
                .spawn(move || {
                    std::thread::sleep(Duration::from_millis(150));
                    handle.update(|state, tx| {
                        let (changed, quit) = state.poll_updater();
                        if quit {
                            tx.quit();
                        } else if changed {
                            tx.instant();
                        }
                    });
                })
                .ok();
        }
    }

    /// Polls the background service on the UI thread. Returns `(ui_changed, quit_for_update)`.
    pub fn poll(&mut self) -> (bool, bool) {
        let Some(running) = &self.running else {
            return (false, false);
        };
        let Ok(mut service) = running.service.lock() else {
            return (false, false);
        };
        if let Some(ticket) = self.check_ticket
            && matches!(service.take_answer(ticket), Some(Answer::Checked(_)))
        {
            self.check_ticket = None;
        }
        if let Some(ticket) = self.install_ticket
            && matches!(service.take_answer(ticket), Some(Answer::Installed(_)))
        {
            self.install_ticket = None;
        }
        let service_changed = service.poll();
        let apply_error = service.take_apply_error();
        let quit = service.take_handoff_quit();
        let snapshot = service.snapshot().clone();
        let next = UpdateStatus::from_snapshot(&snapshot, apply_error);
        let status_changed = next != self.status;
        self.status = next;
        (service_changed || status_changed || quit, quit)
    }

    pub fn check_now(&mut self) {
        if !self.status.can_check() {
            return;
        }
        let Some(running) = &self.running else {
            return;
        };
        if let Ok(mut service) = running.service.lock() {
            self.check_ticket = Some(service.check());
        }
    }

    pub fn install_now(&mut self) {
        if !self.status.can_install() {
            return;
        }
        let Some(running) = &self.running else {
            return;
        };
        if let Ok(mut service) = running.service.lock() {
            self.install_ticket = Some(service.install());
        }
    }

    pub fn dismiss_prompt(&mut self) {
        if let Some(version) = self.status.version.clone() {
            self.dismissed_ready = Some(version);
        }
    }

    /// Version to announce in the in-chat update banner, if the user has not dismissed it.
    pub fn prompt_version(&self) -> Option<&str> {
        match self.status.phase {
            UpdatePhase::Ready => self
                .status
                .version
                .as_deref()
                .filter(|version| self.dismissed_ready.as_deref() != Some(*version)),
            _ => None,
        }
    }
}

/// Human-readable updater status line for Settings › Updates.
pub fn status_line(status: &UpdateStatus) -> String {
    match status.phase {
        UpdatePhase::Disabled => status
            .detail
            .clone()
            .unwrap_or_else(|| "Updates are unavailable in this build.".to_owned()),
        UpdatePhase::Idle => "Ready to check for updates.".to_owned(),
        UpdatePhase::Checking => "Checking GitHub Releases…".to_owned(),
        UpdatePhase::Downloading => {
            let version = status
                .staging_version
                .as_deref()
                .or(status.version.as_deref())
                .unwrap_or("new version");
            match (status.progress, status.downloaded, status.total) {
                (Some(fraction), Some(done), Some(total)) => format!(
                    "Downloading {version} — {}% ({} / {})",
                    (fraction * 100.0).round() as u32,
                    format_bytes(done),
                    format_bytes(total)
                ),
                (Some(fraction), _, _) => format!(
                    "Downloading {version} — {}%",
                    (fraction * 100.0).round() as u32
                ),
                _ => format!("Downloading {version}…"),
            }
        }
        UpdatePhase::UpToDate => "You are running the latest version.".to_owned(),
        UpdatePhase::Ready => format!(
            "Version {} has been downloaded and verified. Restart to apply it.",
            status.version.as_deref().unwrap_or("new")
        ),
        UpdatePhase::DownloadRequired => format!(
            "Version {} is available to download.",
            status.version.as_deref().unwrap_or("new")
        ),
        UpdatePhase::Installing => "Installing update and restarting…".to_owned(),
        UpdatePhase::Installed => format!(
            "Version {} is installed; restart the app to use it.",
            status.version.as_deref().unwrap_or("new")
        ),
        UpdatePhase::Error => status
            .error
            .clone()
            .unwrap_or_else(|| "Update failed.".to_owned()),
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if value >= KIB * KIB {
        format!("{:.1} MB", value / (KIB * KIB))
    } else if value >= KIB {
        format!("{:.0} KB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_banner_matches_updater_contract() {
        let banner = version_banner();
        assert_eq!(
            banner,
            format!("hermes-rune {VERSION} ({})", build_channel())
        );
        assert!(banner.starts_with(&format!("hermes-rune {VERSION} (")));
        assert!(banner.ends_with(')'));
    }

    #[test]
    fn ready_prompt_stays_until_dismissed_for_that_version() {
        let mut updater = Updater {
            auto_check: true,
            status: UpdateStatus {
                phase: UpdatePhase::Ready,
                version: Some("0.2.0".to_owned()),
                ..UpdateStatus::default()
            },
            ..Updater::default()
        };
        assert_eq!(updater.prompt_version(), Some("0.2.0"));
        updater.dismiss_prompt();
        assert_eq!(updater.prompt_version(), None);
        updater.status.version = Some("0.3.0".to_owned());
        assert_eq!(updater.prompt_version(), Some("0.3.0"));
        updater.status.phase = UpdatePhase::Downloading;
        assert_eq!(updater.prompt_version(), None);
    }

    #[test]
    fn status_line_reports_download_progress_and_errors() {
        let downloading = UpdateStatus {
            phase: UpdatePhase::Downloading,
            version: Some("0.2.0".to_owned()),
            staging_version: Some("0.2.0".to_owned()),
            progress: Some(0.5),
            downloaded: Some(10 * 1024 * 1024),
            total: Some(20 * 1024 * 1024),
            ..UpdateStatus::default()
        };
        let line = status_line(&downloading);
        assert!(line.contains("0.2.0"));
        assert!(line.contains("50%"));
        assert!(line.contains("10.0 MB"));
        assert!(line.contains("20.0 MB"));

        let error = UpdateStatus {
            phase: UpdatePhase::Error,
            error: Some("checksum mismatch".to_owned()),
            ..UpdateStatus::default()
        };
        assert_eq!(status_line(&error), "checksum mismatch");
    }
}
