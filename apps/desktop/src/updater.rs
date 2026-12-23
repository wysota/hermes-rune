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
use serde_json::Value;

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
    build_channel_for(option_env!("HERMES_RUNE_CHANNEL"))
}

fn build_channel_for(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("stable") => "stable",
        Some("beta") => "beta",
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
    feed_channel_for(build_channel(), debug_feed_url().is_some())
}

fn feed_channel_for(build: &str, has_debug_feed: bool) -> &'static str {
    match build {
        "stable" => "stable",
        "beta" => "beta",
        "dev" => "dev",
        "local" if has_debug_feed => "local",
        _ => "stable",
    }
}

/// Rolling manifest published on the repository's `beta` prerelease. Stable clients read
/// `releases/latest`, which GitHub keeps pointed at the newest non-prerelease release.
fn beta_feed_url(owner: &str, repo: &str) -> String {
    format!("https://github.com/{owner}/{repo}/releases/download/beta/latest.json")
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
    if config.feed_channel == "beta" {
        return Arc::new(
            rune_update::feed::StaticJsonFeed::new(beta_feed_url(&owner, &repo))
                .with_expected_identity(APP_SLUG, ARTIFACT, "beta"),
        );
    }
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
    handle: Option<rune::AppHandle<State>>,
    /// Version whose release notes were requested, and the fetched notes (if any).
    notes_version: Option<String>,
    notes: Option<String>,
    notes_loading: bool,
    notes_failed: bool,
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
            handle: None,
            notes_version: None,
            notes: None,
            notes_loading: false,
            notes_failed: false,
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
        self.handle = handle.clone();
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
        drop(service);
        let next = UpdateStatus::from_snapshot(&snapshot, apply_error);
        let status_changed = next != self.status;
        self.status = next;
        self.ensure_release_notes();
        (service_changed || status_changed || quit, quit)
    }

    /// Fetch release notes for the version the updater is offering, unless the embedded changelog
    /// already carries that section.
    fn ensure_release_notes(&mut self) {
        let Some(version) = self
            .status
            .version
            .clone()
            .or_else(|| self.status.staging_version.clone())
            .filter(|version| !version.trim().is_empty())
        else {
            return;
        };
        if self.notes_version.as_deref() == Some(version.as_str()) {
            return;
        }
        self.notes_version = Some(version.clone());
        self.notes = None;
        self.notes_loading = false;
        self.notes_failed = false;
        if crate::changelog::release_notes(&version).is_some() {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        self.notes_loading = true;
        let requested = version.clone();
        let spawned = rune::task::spawn("hermes release notes", move || {
            let notes = fetch_release_notes(&requested);
            handle.update(move |state, tx| {
                state.updater.receive_release_notes(&requested, notes);
                tx.instant();
            });
        });
        if spawned.is_err() {
            self.notes_loading = false;
            self.notes_failed = true;
        }
    }

    pub(crate) fn receive_release_notes(&mut self, version: &str, notes: Option<String>) {
        if self.notes_version.as_deref() != Some(version) {
            return;
        }
        self.notes_loading = false;
        self.notes = notes
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        self.notes_failed = self.notes.is_none();
    }

    /// A newer version currently offered by the updater, if it differs from the running build.
    pub fn update_version(&self) -> Option<&str> {
        self.status
            .version
            .as_deref()
            .filter(|version| !version.trim().is_empty() && *version != VERSION)
    }

    /// Release notes Markdown for a version: fetched notes win, then the embedded changelog.
    pub fn release_notes_text(&self, version: &str) -> Option<String> {
        if self.notes_version.as_deref() == Some(version)
            && let Some(notes) = self.notes.as_deref().filter(|text| !text.trim().is_empty())
        {
            return Some(notes.to_owned());
        }
        crate::changelog::release_notes(version).map(|release| release.body)
    }

    pub fn release_notes_loading(&self, version: &str) -> bool {
        self.notes_loading && self.notes_version.as_deref() == Some(version)
    }

    pub fn release_notes_failed(&self, version: &str) -> bool {
        self.notes_failed && self.notes_version.as_deref() == Some(version)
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

fn fetch_release_notes(version: &str) -> Option<String> {
    if let Some(url) = debug_feed_url()
        && let Some(body) = http_get_text(&url)
        && let Some(notes) = parse_manifest_notes(&body)
    {
        return Some(notes);
    }
    let (owner, repo) = repository();
    let tag = format!("v{}", version.trim().trim_start_matches(['v', 'V']));
    let url = format!("https://api.github.com/repos/{owner}/{repo}/releases/tags/{tag}");
    let body = http_get_text(&url)?;
    parse_github_release_body(&body)
}

fn http_get_text(url: &str) -> Option<String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(5))
        .user_agent(format!("{APP_SLUG}/{VERSION}"))
        .build()
        .ok()?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = response.bytes().ok()?;
    if bytes.len() > 128 * 1024 {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_manifest_notes(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    value
        .get("release")?
        .get("notes")?
        .as_str()
        .map(str::trim)
        .filter(|notes| !notes.is_empty())
        .map(str::to_owned)
}

fn parse_github_release_body(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    value
        .get("body")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|notes| !notes.is_empty())
        .map(str::to_owned)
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
    fn build_and_feed_channels_are_separate_and_beta_reads_its_rolling_manifest() {
        assert_eq!(build_channel_for(Some("stable")), "stable");
        assert_eq!(build_channel_for(Some("beta")), "beta");
        assert_eq!(build_channel_for(Some("dev")), "dev");
        assert_eq!(build_channel_for(None), "local");
        assert_eq!(feed_channel_for("stable", false), "stable");
        assert_eq!(feed_channel_for("beta", false), "beta");
        assert_eq!(feed_channel_for("local", false), "stable");
        assert_eq!(feed_channel_for("local", true), "local");
        assert_eq!(
            beta_feed_url("wysota", "hermes-rune"),
            "https://github.com/wysota/hermes-rune/releases/download/beta/latest.json"
        );
    }

    #[test]
    fn release_notes_payloads_are_parsed() {
        let manifest = serde_json::json!({
            "release": {"version": "0.2.0", "notes": "### Added\n- Changelog"}
        });
        assert_eq!(
            parse_manifest_notes(&manifest.to_string()).as_deref(),
            Some("### Added\n- Changelog")
        );
        let release = serde_json::json!({"tag_name": "v0.2.0", "body": "## What's new\n- Fixed"});
        assert_eq!(
            parse_github_release_body(&release.to_string()).as_deref(),
            Some("## What's new\n- Fixed")
        );
        assert!(parse_github_release_body("{}").is_none());
    }

    #[test]
    fn fetched_release_notes_override_fallbacks_only_for_the_requested_version() {
        let mut updater = Updater::default();
        updater.notes_version = Some("0.2.0".to_owned());
        updater.notes_loading = true;
        assert!(updater.release_notes_loading("0.2.0"));
        updater.receive_release_notes("0.2.0", Some("### Added\n- Notes".to_owned()));
        assert_eq!(
            updater.release_notes_text("0.2.0").as_deref(),
            Some("### Added\n- Notes")
        );
        assert!(!updater.release_notes_loading("0.2.0"));
        // Embedded changelog remains available without network.
        assert!(updater.release_notes_text(VERSION).is_some());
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
