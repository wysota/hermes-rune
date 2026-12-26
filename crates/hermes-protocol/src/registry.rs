//! Registry of named, independent Hermes gateway connections.
//!
//! A profile (or any other caller-chosen key) owns its own [`GatewayClient`] and WebSocket
//! connection. Requests are routed by key, so concurrent profiles never share request ids, active
//! profile state or socket lifetime. Dropping or removing one entry closes only that connection.
//!
//! Each entry also runs a lightweight supervisor thread: when its socket closes it records the
//! status, then retries with capped exponential backoff plus per-entry jitter, resolving a fresh
//! dial target from the entry's route (so one-use tickets and remote sessions are re-minted). A
//! reconnect installs a new unique [`ConnectionInfo::instance`], so late notices from the old
//! socket stay tagged with the old instance and never leak into the replacement. After a retry
//! cycle reaches `Error` the supervisor stays alive, keeps the safe diagnostic and resumes a fresh
//! backoff cycle after `max_delay_ms` (or sooner when its policy is changed).
//!
//! A caller that owns reconnect itself (the desktop app's active profile) must disable registry
//! supervision for that entry with [`ConnectionRegistry::register_with_policy`] (or
//! [`ConnectionRegistry::set_auto_reconnect`]) so there is exactly one dialling owner and no
//! competing hidden socket.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::attach::{Endpoint, GatewayTarget, LocalGatewayAccess, resolve_target};
use crate::auth::{
    RemoteSession, list_local_gateway_sessions, list_remote_sessions_for_profile_with_headers,
    profile_rest_request, read_gateway_media_for, search_gateway_sessions,
};
use crate::client::{Connection, GatewayClient, Notice};
use crate::error::ProtocolError;
use crate::model::{CapabilitiesResult, ClientIdentity, PaginatedSessions, SessionSearchResult};

/// Metadata for one live connection in a [`ConnectionRegistry`]. Contains no credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// A socket is dialling/reconnecting.
    Connecting,
    /// Connected, handshake completed.
    Ready,
    /// Socket closed (intentional close or unexpected drop before reconnect).
    Closed,
    /// Reconnect failed and the entry has an error until the next attempt/manual reconnect.
    Error,
}

#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    pub key: String,
    pub profile: String,
    pub host: String,
    /// HTTP(S) origin for same-profile REST calls when the gateway exposed one (no credentials).
    pub origin: Option<String>,
    /// True when this entry has loopback local-gateway HTTP metadata for native REST/media calls.
    pub local_http_available: bool,
    /// True when the caller attached a retained imported remote session (reference only; no
    /// cookie/token/header material is stored or shown here).
    pub remote_session: bool,
    pub status: ConnectionStatus,
    pub capabilities: CapabilitiesResult,
    /// Monotonic identity of this socket registration. Replacing or redialling a key gets a new
    /// instance, letting callers discard queued notices from the previous socket.
    pub instance: u64,
    /// Safe, credential-free diagnostic for the last connection/reconnect failure.
    pub last_error: Option<String>,
}

/// Per-entry supervision policy (automatic reconnect with capped exponential backoff + jitter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupervisionPolicy {
    pub auto_reconnect: bool,
    pub max_attempts: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
}

impl Default for SupervisionPolicy {
    fn default() -> Self {
        Self {
            auto_reconnect: true,
            max_attempts: 6,
            base_delay_ms: 120,
            max_delay_ms: 2_000,
        }
    }
}

impl SupervisionPolicy {
    /// Delay before retry `attempt` (1-based) with deterministic jitter from `seed`.
    pub fn delay(&self, attempt: u32, seed: u64) -> Duration {
        let attempt = attempt.max(1);
        let shift = (attempt - 1).min(16);
        let base = self
            .base_delay_ms
            .max(1)
            .saturating_mul(1u64 << shift)
            .min(self.max_delay_ms.max(1));
        let jitter_range = self.base_delay_ms.max(1) / 2 + 1;
        let jitter =
            mix64(seed ^ u64::from(attempt).wrapping_mul(0x9E37_79B9_7F4A_7C15)) % jitter_range;
        Duration::from_millis(base.saturating_add(jitter))
    }
}

/// Routing context for one profile connection: the safe origin, loopback local HTTP metadata,
/// an optional in-memory `RemoteSession` reference (never serialized; redacted in `Debug`) and
/// the endpoint used for REST/media calls. Callers obtain it by profile key from the registry and
/// never fall back to another profile's active endpoint.
#[derive(Clone)]
pub struct ConnectionRoute {
    key: String,
    instance: u64,
    endpoint: Endpoint,
    local_http: Option<LocalGatewayAccess>,
}

impl fmt::Debug for ConnectionRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionRoute")
            .field("key", &self.key)
            .field("instance", &self.instance)
            .field("origin", &self.origin())
            .field(
                "local_http",
                &self.local_http.as_ref().map(|a| &a.api_origin),
            )
            .field(
                "remote_session",
                &self.remote_session().map(|s| s.credential_kind()),
            )
            .finish()
    }
}

impl ConnectionRoute {
    /// Profile key that owns this route.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Socket registration instance this route belongs to.
    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// Safe HTTP(S) origin for REST calls (never contains tokens, headers or credentials).
    pub fn origin(&self) -> Option<String> {
        match &self.endpoint {
            Endpoint::RemoteSignIn { session } => safe_origin(session.base_url()),
            Endpoint::Remote { url, .. } => safe_origin(url),
            Endpoint::LocalAttach { .. } => self
                .local_http
                .as_ref()
                .and_then(|access| safe_origin(&access.api_origin)),
        }
    }

    /// Loopback local-gateway HTTP metadata stored for this entry, if any (no secrets).
    pub fn local_http(&self) -> Option<&LocalGatewayAccess> {
        self.local_http.as_ref()
    }

    /// True when this entry has loopback local-gateway HTTP metadata.
    pub fn has_local_http(&self) -> bool {
        self.local_http.is_some()
    }

    /// True when the active transport is a local attach (REST uses loopback local HTTP).
    pub fn is_local_attach(&self) -> bool {
        matches!(self.endpoint, Endpoint::LocalAttach { .. })
    }

    /// True when local loopback REST may be used for this profile (a named profile needs a home).
    pub fn local_rest_allowed(&self, profile: Option<&str>, profile_home: Option<&str>) -> bool {
        self.local_http.is_some()
            && (profile.is_none() || profile_home.is_some_and(|home| !home.trim().is_empty()))
    }

    /// Retained in-memory remote session reference (cookie/token owner), if this route uses one.
    pub fn remote_session(&self) -> Option<Arc<RemoteSession>> {
        match &self.endpoint {
            Endpoint::RemoteSignIn { session } => Some(session.clone()),
            _ => None,
        }
    }

    fn set_instance(&mut self, instance: u64) {
        self.instance = instance;
    }

    fn set_key(&mut self, key: &str) {
        self.key = key.to_owned();
    }

    /// Clone of the route endpoint (contains any in-memory token/session; never display).
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Profile-scoped REST request through this entry's endpoint/local HTTP metadata.
    pub fn profile_rest(
        &self,
        profile_home: Option<&str>,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ProtocolError> {
        profile_rest_request(
            &self.endpoint,
            self.local_http.as_ref(),
            profile_home,
            method,
            path,
            body,
        )
    }

    /// Authoritative REST session list for this entry (local loopback or remote REST).
    pub fn list_sessions_for_profile(
        &self,
        profile_home: Option<&str>,
        limit: usize,
        offset: usize,
        profile: Option<&str>,
    ) -> Result<PaginatedSessions, ProtocolError> {
        match &self.endpoint {
            Endpoint::LocalAttach { .. } => {
                if !self.local_rest_allowed(profile, profile_home) {
                    return Err(ProtocolError::Config(
                        "local gateway REST access needs a profile home for a named profile"
                            .to_owned(),
                    ));
                }
                let access = self.local_http.as_ref().ok_or_else(|| {
                    ProtocolError::Config(
                        "Local gateway HTTP access metadata is unavailable.".to_owned(),
                    )
                })?;
                list_local_gateway_sessions(access, profile_home, limit, offset)
            }
            Endpoint::RemoteSignIn { session } => {
                session.list_sessions_for_profile(limit, offset, profile)
            }
            Endpoint::Remote {
                url,
                token,
                headers,
            } => list_remote_sessions_for_profile_with_headers(
                url,
                token.as_deref(),
                headers
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone())),
                limit,
                offset,
                profile,
            ),
        }
    }

    /// Search through this entry's gateway REST endpoint (profile-scoped).
    pub fn search_sessions_for_profile(
        &self,
        profile_home: Option<&str>,
        query: &str,
        limit: usize,
        profile: Option<&str>,
    ) -> Result<SessionSearchResult, ProtocolError> {
        search_gateway_sessions(
            &self.endpoint,
            self.local_http.as_ref(),
            profile_home,
            query,
            limit,
            profile,
        )
    }

    /// Read one media asset through this entry's endpoint (never mixed with another profile).
    pub fn read_media(
        &self,
        path: &str,
        session_id: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Vec<u8>, ProtocolError> {
        read_gateway_media_for(&self.endpoint, path, session_id, profile)
    }
}

fn safe_origin(raw: &str) -> Option<String> {
    let parsed = crate::auth::http_base(raw).ok()?.0;
    let origin = parsed.origin().ascii_serialization();
    if origin == "null" {
        Some(parsed.as_str().trim_end_matches('/').to_owned())
    } else {
        Some(origin)
    }
}

fn route_from_target(
    key: String,
    instance: u64,
    target: &crate::attach::GatewayTarget,
) -> ConnectionRoute {
    let local_http = target.local_http.clone();
    let endpoint = if local_http.is_some() {
        Endpoint::LocalAttach { hermes_bin: None }
    } else {
        let url = target
            .url
            .strip_suffix("/api/ws")
            .unwrap_or(&target.url)
            .to_owned();
        Endpoint::Remote {
            url,
            token: None,
            headers: target.headers.clone(),
        }
    };
    ConnectionRoute {
        key,
        instance,
        endpoint,
        local_http,
    }
}

#[derive(Debug, Clone)]
struct RouteIdentity {
    key: String,
    profile: String,
}

struct LiveConnection {
    info: ConnectionInfo,
    route: ConnectionRoute,
    client: GatewayClient,
    owned: Option<Connection>,
    identity: Arc<RwLock<RouteIdentity>>,
    forwarder: Option<JoinHandle<()>>,
    policy: Arc<Mutex<SupervisionPolicy>>,
    client_identity: ClientIdentity,
}

struct SupervisorHandle {
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    join: Option<JoinHandle<()>>,
}

impl SupervisorHandle {
    fn notify(&self) {
        let (lock, cvar) = &*self.wake;
        let mut generation = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *generation = generation.wrapping_add(1);
        cvar.notify_all();
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.notify();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for SupervisorHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

struct RegistryEntry {
    live: Arc<Mutex<LiveConnection>>,
    supervisor: Option<SupervisorHandle>,
}

impl RegistryEntry {
    fn lock(&self) -> std::sync::MutexGuard<'_, LiveConnection> {
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn shutdown(&mut self) {
        if let Some(mut supervisor) = self.supervisor.take() {
            supervisor.stop();
        }
        let (owned, forwarder) = {
            let mut live = self.lock();
            (live.owned.take(), live.forwarder.take())
        };
        drop(owned);
        if let Some(forwarder) = forwarder {
            let _ = forwarder.join();
        }
    }
}

impl Drop for RegistryEntry {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// A gateway notice tagged with the connection key and profile that produced it.
///
/// Events and server → client requests from different sockets share one receiver but remain
/// attributable, so callers can update the matching profile workspace and reply through the
/// correct connection. `instance` is the socket registration that emitted it; notices from a
/// previous instance cannot be attributed to a reconnected one.
#[derive(Debug, Clone)]
pub struct RoutedNotice {
    pub key: String,
    pub profile: String,
    /// Registration instance from the emitting socket; compare with [`ConnectionInfo::instance`]
    /// to ignore notices still queued from a previous socket under the same key.
    pub instance: u64,
    pub notice: Notice,
}

/// A connection entry's status after the registry changed it: a registration, a drop, a reconnect
/// attempt, a reconnect failure or a recovery (HER-258). Carries no credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionStatusChange {
    pub key: String,
    pub profile: String,
    pub instance: u64,
    pub status: ConnectionStatus,
    pub last_error: Option<String>,
}

type StatusSender = Arc<Mutex<Option<Sender<ConnectionStatusChange>>>>;

fn publish_status(status_tx: &StatusSender, info: &ConnectionInfo) {
    let sender = status_tx
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if let Some(sender) = sender {
        let _ = sender.send(ConnectionStatusChange {
            key: info.key.clone(),
            profile: info.profile.clone(),
            instance: info.instance,
            status: info.status,
            last_error: info.last_error.clone(),
        });
    }
}

/// Applies a status change under the entry lock and publishes the resulting state after the lock
/// is released. Publishing only happens when `change` reports a real change.
fn change_status(
    live: &Arc<Mutex<LiveConnection>>,
    status_tx: &StatusSender,
    change: impl FnOnce(&mut LiveConnection) -> bool,
) {
    let published = {
        let mut live = live.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if change(&mut live) {
            Some(live.info.clone())
        } else {
            None
        }
    };
    if let Some(info) = published {
        publish_status(status_tx, &info);
    }
}

/// Multiple independent gateway connections addressed by key (normally the active profile).
///
/// Each entry owns a distinct socket thread and supervisor. Requests and server-request replies
/// are routed to the entry selected by key; closing one entry leaves all others connected and
/// supervised independently.
/// Default time a disconnected profile's route/session reference is retained for reconnect.
pub const DEFAULT_RETAINED_ROUTE_TTL: Duration = Duration::from_secs(5 * 60);
/// Default maximum number of disconnected routes retained at once (oldest evicted first).
pub const DEFAULT_MAX_RETAINED_ROUTES: usize = 8;

#[derive(Clone)]
struct RetainedRoute {
    route: ConnectionRoute,
    retained_at: Instant,
    order: u64,
}

pub struct ConnectionRegistry {
    entries: HashMap<String, RegistryEntry>,
    /// Shared sink for status changes; set by [`Self::route_status_changes`].
    status_tx: StatusSender,
    /// Routes kept across a socket drop/reconnect (for example a `RemoteSession` reference and
    /// local HTTP metadata) keyed by profile. Entries expire after `retained_ttl`, are bounded by
    /// `max_retained_routes` (oldest first), and are dropped on logout/clear.
    retained_routes: HashMap<String, RetainedRoute>,
    retained_ttl: Duration,
    max_retained_routes: usize,
    next_retained_order: u64,
    notice_tx: Arc<Mutex<Option<Sender<RoutedNotice>>>>,
    next_instance: Arc<AtomicU64>,
    next_seed: u64,
}

impl Default for ConnectionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionRegistry {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            status_tx: Arc::new(Mutex::new(None)),
            retained_routes: HashMap::new(),
            retained_ttl: DEFAULT_RETAINED_ROUTE_TTL,
            max_retained_routes: DEFAULT_MAX_RETAINED_ROUTES,
            next_retained_order: 0,
            notice_tx: Arc::new(Mutex::new(None)),
            next_instance: Arc::new(AtomicU64::new(1)),
            next_seed: fresh_seed(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Keys of all live connections, sorted for deterministic UI/test snapshots.
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.entries.keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn info(&self, key: &str) -> Option<ConnectionInfo> {
        self.entries.get(key).map(|entry| entry.lock().info.clone())
    }

    /// Current automatic reconnect policy for one entry.
    pub fn supervision(&self, key: &str) -> Option<SupervisionPolicy> {
        let entry = self.entries.get(key)?;
        let live = entry.lock();
        Some(
            *live
                .policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    /// Change the automatic reconnect policy for one entry without affecting others.
    pub fn set_supervision(&mut self, key: &str, policy: SupervisionPolicy) -> bool {
        let Some(entry) = self.entries.get(key) else {
            return false;
        };
        *entry
            .lock()
            .policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
        if let Some(supervisor) = &entry.supervisor {
            supervisor.notify();
        }
        true
    }

    /// Enable/disable automatic reconnect for one entry.
    pub fn set_auto_reconnect(&mut self, key: &str, enabled: bool) -> bool {
        let Some(entry) = self.entries.get(key) else {
            return false;
        };
        {
            let live = entry.lock();
            let mut policy = live
                .policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            policy.auto_reconnect = enabled;
        }
        if let Some(supervisor) = &entry.supervisor {
            supervisor.notify();
        }
        true
    }

    /// Redial an existing key with the same profile, replacing its socket/instance.
    pub fn reconnect(
        &mut self,
        key: &str,
        target: GatewayTarget,
        identity: ClientIdentity,
    ) -> Result<ConnectionInfo, ProtocolError> {
        let profile = self
            .entries
            .get(key)
            .map(|entry| entry.lock().info.profile.clone())
            .ok_or_else(|| ProtocolError::Config(format!("unknown gateway connection `{key}`")))?;
        self.connect(key, &profile, target, identity)
    }

    /// Mark whether a retained imported remote session is attached to this connection. Only the
    /// boolean reference is stored; cookies/tokens/headers stay in their existing in-memory owner.
    pub fn set_remote_session(&mut self, key: &str, present: bool) -> bool {
        let Some(entry) = self.entries.get(key) else {
            return false;
        };
        entry.lock().info.remote_session = present;
        true
    }

    /// Store the profile routing metadata for a live connection entry. `origin`, local HTTP
    /// availability and the session reference are updated atomically and never duplicated in UI
    /// state.
    pub fn set_route(
        &mut self,
        key: &str,
        endpoint: Endpoint,
        local_http: Option<LocalGatewayAccess>,
    ) -> bool {
        let Some(entry) = self.entries.get(key) else {
            return false;
        };
        let mut live = entry.lock();
        let route = ConnectionRoute {
            key: live.info.key.clone(),
            instance: live.info.instance,
            endpoint,
            local_http,
        };
        live.info.origin = route.origin();
        live.info.local_http_available = route.has_local_http();
        live.info.remote_session = route.remote_session().is_some();
        live.route = route;
        self.retained_routes.remove(key);
        true
    }

    /// Configure retention limits for disconnected routes (TTL and maximum entries). Existing
    /// expired entries are pruned immediately; size overflow evicts the oldest retained entries.
    pub fn set_retained_route_limits(&mut self, ttl: Duration, max_routes: usize) {
        self.retained_ttl = ttl;
        self.max_retained_routes = max_routes.max(1);
        self.prune_retained_routes();
        self.enforce_retained_route_cap();
    }

    /// Remove retained routes whose TTL elapsed.
    pub fn prune_retained_routes(&mut self) {
        self.prune_retained_routes_at(Instant::now());
    }

    /// Deterministic-clock variant used by tests to verify TTL expiry without sleeping.
    pub fn prune_retained_routes_at(&mut self, now: Instant) {
        let ttl = self.retained_ttl;
        self.retained_routes
            .retain(|_, retained| now.saturating_duration_since(retained.retained_at) <= ttl);
    }

    /// Number of currently retained (not yet pruned) disconnected routes.
    pub fn retained_route_count(&self) -> usize {
        self.retained_routes.len()
    }

    /// Drop all retained routes/session references (logout or full connection reset).
    pub fn clear_retained_routes(&mut self) {
        self.retained_routes.clear();
    }

    /// Drop one profile's retained route/session reference (auth invalidation/logout).
    pub fn clear_retained_routes_for(&mut self, key: &str) {
        self.retained_routes.remove(key);
    }

    fn enforce_retained_route_cap(&mut self) {
        while self.retained_routes.len() > self.max_retained_routes {
            let Some(oldest) = self
                .retained_routes
                .iter()
                .min_by_key(|(_, retained)| retained.order)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.retained_routes.remove(&oldest);
        }
    }

    fn insert_retained_route(&mut self, key: String, route: ConnectionRoute) {
        let now = Instant::now();
        self.prune_retained_routes_at(now);
        self.retained_routes.remove(&key);
        self.next_retained_order = self.next_retained_order.wrapping_add(1);
        self.retained_routes.insert(
            key,
            RetainedRoute {
                route,
                retained_at: now,
                order: self.next_retained_order,
            },
        );
        self.enforce_retained_route_cap();
    }

    fn retained_route(&self, key: &str, now: Instant) -> Option<&ConnectionRoute> {
        self.retained_routes
            .get(key)
            .filter(|retained| {
                now.saturating_duration_since(retained.retained_at) <= self.retained_ttl
            })
            .map(|retained| &retained.route)
    }

    /// Keep an endpoint/session route for a profile whose next connection is being negotiated
    /// (for example after interactive sign-in). Replaced once `set_route` stores the live route.
    pub fn retain_endpoint(&mut self, key: &str, endpoint: Endpoint) {
        self.insert_retained_route(
            key.to_owned(),
            ConnectionRoute {
                key: key.to_owned(),
                instance: 0,
                endpoint,
                local_http: None,
            },
        );
    }

    /// Route for a live connection keyed by profile (cloned; safe to move into worker threads).
    pub fn route(&self, key: &str) -> Option<ConnectionRoute> {
        self.entries
            .get(key)
            .map(|entry| entry.lock().route.clone())
    }

    /// Endpoint used to reconnect a profile: a freshly retained route (interactive sign-in)
    /// takes precedence over the previous live entry; otherwise the live route is used.
    pub fn endpoint_for(&self, key: &str) -> Option<Endpoint> {
        if let Some(route) = self.retained_route(key, Instant::now()) {
            return Some(route.endpoint.clone());
        }
        self.entries
            .get(key)
            .map(|entry| entry.lock().route.endpoint.clone())
    }

    /// Retained in-memory remote session reference for one profile, if any.
    pub fn remote_session(&self, key: &str) -> Option<Arc<RemoteSession>> {
        if let Some(entry) = self.entries.get(key) {
            return entry.lock().route.remote_session();
        }
        self.retained_route(key, Instant::now())?.remote_session()
    }

    /// Safe REST origin for the selected profile connection, if known.
    pub fn rest_origin(&self, key: &str) -> Option<String> {
        self.entries.get(key).and_then(|entry| {
            let live = entry.lock();
            live.info.origin.clone()
        })
    }

    /// True when this connection can route loopback native REST/media calls.
    pub fn has_local_http(&self, key: &str) -> bool {
        self.entries
            .get(key)
            .is_some_and(|entry| entry.lock().info.local_http_available)
    }

    /// Profile-scoped REST request routed by connection key.
    pub fn profile_rest(
        &self,
        key: &str,
        profile_home: Option<&str>,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ProtocolError> {
        self.route_or_err(key)?
            .profile_rest(profile_home, method, path, body)
    }

    /// Authoritative REST session list routed by connection key.
    pub fn list_sessions_for_profile(
        &self,
        key: &str,
        profile_home: Option<&str>,
        limit: usize,
        offset: usize,
        profile: Option<&str>,
    ) -> Result<PaginatedSessions, ProtocolError> {
        self.route_or_err(key)?
            .list_sessions_for_profile(profile_home, limit, offset, profile)
    }

    /// REST session search routed by connection key.
    pub fn search_sessions_for_profile(
        &self,
        key: &str,
        profile_home: Option<&str>,
        query: &str,
        limit: usize,
        profile: Option<&str>,
    ) -> Result<SessionSearchResult, ProtocolError> {
        self.route_or_err(key)?
            .search_sessions_for_profile(profile_home, query, limit, profile)
    }

    /// Media fetch routed by connection key.
    pub fn read_media(
        &self,
        key: &str,
        path: &str,
        session_id: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Vec<u8>, ProtocolError> {
        self.route_or_err(key)?
            .read_media(path, session_id, profile)
    }

    fn route_or_err(&self, key: &str) -> Result<ConnectionRoute, ProtocolError> {
        self.route(key)
            .ok_or_else(|| ProtocolError::Config(format!("unknown gateway connection `{key}`")))
    }

    /// Dial `target` into its own socket and register it under `key`. `profile` becomes that
    /// connection's default profile for profile-scoped RPC methods. Replacing an existing key
    /// closes the previous connection only after the new one has completed its handshake.
    pub fn connect(
        &mut self,
        key: &str,
        profile: &str,
        target: GatewayTarget,
        identity: ClientIdentity,
    ) -> Result<ConnectionInfo, ProtocolError> {
        let key = normalize_key(key)?;
        let profile = normalize_profile(profile);
        let connection = GatewayClient::connect(target, identity.clone())?;
        connection.client.set_profile(Some(profile.as_str()));
        self.register_inner(
            key,
            profile,
            connection,
            identity,
            SupervisionPolicy::default(),
        )
    }

    /// Register an already established connection. Mostly useful to embed callers that built
    /// the connection separately (for example to reuse an imported remote session).
    pub fn register(
        &mut self,
        key: String,
        profile: String,
        connection: Connection,
    ) -> Result<ConnectionInfo, ProtocolError> {
        self.register_with_policy(key, profile, connection, SupervisionPolicy::default())
    }

    /// Register an already established connection with an explicit supervision policy.
    ///
    /// This is the race-free way to opt an entry out of registry-managed reconnect (for example
    /// when the caller's own state machine owns reconnect for the active profile): pass a policy
    /// with `auto_reconnect: false` so the entry never dials in the background while the caller
    /// handles failure/backoff itself. Calling [`Self::set_auto_reconnect`] later can hand
    /// supervision back to the registry at any time.
    pub fn register_with_policy(
        &mut self,
        key: String,
        profile: String,
        connection: Connection,
        policy: SupervisionPolicy,
    ) -> Result<ConnectionInfo, ProtocolError> {
        self.register_inner(key, profile, connection, ClientIdentity::default(), policy)
    }

    fn register_inner(
        &mut self,
        key: String,
        profile: String,
        connection: Connection,
        client_identity: ClientIdentity,
        supervision: SupervisionPolicy,
    ) -> Result<ConnectionInfo, ProtocolError> {
        let key = normalize_key(&key)?;
        let profile = normalize_profile(&profile);
        connection.client.set_profile(Some(profile.as_str()));
        let instance = self.next_instance.fetch_add(1, Ordering::Relaxed).max(1);
        let route = route_from_target(key.clone(), instance, &connection.target);
        let info = ConnectionInfo {
            key: key.clone(),
            profile: profile.clone(),
            host: connection.target.display_host.clone(),
            origin: route.origin(),
            local_http_available: route.has_local_http(),
            remote_session: route.remote_session().is_some(),
            status: ConnectionStatus::Ready,
            capabilities: connection.capabilities.clone(),
            instance,
            last_error: None,
        };
        let identity = Arc::new(RwLock::new(RouteIdentity {
            key: key.clone(),
            profile: profile.clone(),
        }));
        let policy = Arc::new(Mutex::new(supervision));
        let seed = self.next_seed;
        self.next_seed = mix64(self.next_seed);
        let mut connection = connection;
        let notices = {
            let sender = self
                .notice_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            if sender.is_some() {
                connection.take_notices()
            } else {
                None
            }
        };
        let live = Arc::new(Mutex::new(LiveConnection {
            info: info.clone(),
            route,
            client: connection.client.clone(),
            owned: Some(connection),
            identity: identity.clone(),
            forwarder: None,
            policy: policy.clone(),
            client_identity: client_identity.clone(),
        }));
        if let (Some(sender), Some(notices)) = (
            self.notice_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            notices,
        ) {
            let handle = spawn_notice_forwarder(
                live.clone(),
                identity.clone(),
                instance,
                notices,
                sender,
                self.status_tx.clone(),
            )?;
            live.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .forwarder = Some(handle);
        }
        let supervisor = Some(spawn_supervisor(
            live.clone(),
            self.notice_tx.clone(),
            self.status_tx.clone(),
            self.next_instance.clone(),
            policy,
            seed,
        ));
        self.retained_routes.remove(&key);
        // Replacing a key closes the old socket and stops its supervisor/bridge before installing
        // the new entry, so stale events cannot be attributed to the replacement connection.
        if let Some(mut old) = self.entries.remove(&key) {
            old.shutdown();
        }
        publish_status(&self.status_tx, &info);
        self.entries.insert(key, RegistryEntry { live, supervisor });
        Ok(info)
    }

    /// Enable the connection status stream and return its receiver (HER-258). Every status change of
    /// every entry, registered before or after this call, is sent on it. Returns `None` when the
    /// stream was already enabled.
    pub fn route_status_changes(&mut self) -> Option<Receiver<ConnectionStatusChange>> {
        let mut guard = self
            .status_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_some() {
            return None;
        }
        let (sender, receiver) = channel();
        *guard = Some(sender);
        Some(receiver)
    }

    /// Enable the shared routed notice stream and return its receiver. All existing connections
    /// are attached immediately and connections registered later attach automatically.
    ///
    /// Returns `None` when routing was already enabled; calling this more than once would detach
    /// the earlier receiver from future connections.
    pub fn route_notices(&mut self) -> Option<Receiver<RoutedNotice>> {
        let mut guard = self
            .notice_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_some() {
            return None;
        }
        let (sender, receiver) = channel();
        *guard = Some(sender.clone());
        drop(guard);
        let status_tx = self.status_tx.clone();
        for entry in self.entries.values_mut() {
            let mut live = entry.lock();
            if live.forwarder.is_some() {
                continue;
            }
            let notices = live
                .owned
                .as_mut()
                .and_then(|connection| connection.take_notices());
            if let Some(notices) = notices {
                let identity = live.identity.clone();
                let instance = live.info.instance;
                match spawn_notice_forwarder(
                    entry.live.clone(),
                    identity,
                    instance,
                    notices,
                    sender.clone(),
                    status_tx.clone(),
                ) {
                    Ok(handle) => live.forwarder = Some(handle),
                    Err(_) => {
                        // A forwarder can only fail here if the OS refuses a thread; keep the
                        // connection usable and report no routed notices for it rather than panic.
                    }
                }
            }
        }
        Some(receiver)
    }

    /// A cloneable handle to the connection's client. Requests sent through it still go to this
    /// entry's socket, but callers that need routing guarantees should prefer the registry methods.
    pub fn client(&self, key: &str) -> Option<GatewayClient> {
        self.entries
            .get(key)
            .map(|entry| entry.lock().client.clone())
    }

    /// Move the connection's notice receiver to a caller-managed bridge. Can be taken once per
    /// connection.
    pub fn take_notices(&mut self, key: &str) -> Option<Receiver<Notice>> {
        let entry = self.entries.get_mut(key)?;
        let mut live = entry.lock();
        live.owned.as_mut()?.take_notices()
    }

    /// Route one ordinary JSON-RPC request to the connection registered under `key`.
    pub fn request(&self, key: &str, method: &str, params: Value) -> Result<Value, ProtocolError> {
        let client = self.client_or_err(key)?;
        client.request(method, params)
    }

    /// Route a request with an explicit profile override on the selected connection.
    pub fn request_for_profile(
        &self,
        key: &str,
        profile: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, ProtocolError> {
        let client = self.client_or_err(key)?;
        client.request_for_profile(profile, method, params)
    }

    pub fn request_with_timeout(
        &self,
        key: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProtocolError> {
        let client = self.client_or_err(key)?;
        client.request_with_timeout(method, params, timeout)
    }

    /// Answer a server → client request on the selected connection.
    pub fn respond(&self, key: &str, id: Value, result: Value) -> Result<(), ProtocolError> {
        let client = self.client_or_err(key)?;
        client.respond(id, result)
    }

    /// Reject a server → client request on the selected connection.
    pub fn respond_error(
        &self,
        key: &str,
        id: Value,
        code: i64,
        message: &str,
    ) -> Result<(), ProtocolError> {
        let client = self.client_or_err(key)?;
        client.respond_error(id, code, message)
    }

    /// Answer the server → client request carried by a routed notice through the connection
    /// that emitted it. Rejects a notice that is not a server request.
    pub fn answer_routed(&self, routed: &RoutedNotice, result: Value) -> Result<(), ProtocolError> {
        let Notice::ServerRequest { id, .. } = &routed.notice else {
            return Err(ProtocolError::Config(
                "routed notice is not a server request".to_owned(),
            ));
        };
        self.respond(&routed.key, id.clone(), result)
    }

    /// Reject the server → client request carried by a routed notice through the connection
    /// that emitted it.
    pub fn decline_routed(
        &self,
        routed: &RoutedNotice,
        code: i64,
        message: &str,
    ) -> Result<(), ProtocolError> {
        let Notice::ServerRequest { id, .. } = &routed.notice else {
            return Err(ProtocolError::Config(
                "routed notice is not a server request".to_owned(),
            ));
        };
        self.respond_error(&routed.key, id.clone(), code, message)
    }

    fn client_or_err(&self, key: &str) -> Result<GatewayClient, ProtocolError> {
        self.client(key)
            .ok_or_else(|| ProtocolError::Config(format!("unknown gateway connection `{key}`")))
    }

    /// Move a connection to another key/profile without redialling (for example after switching
    /// the active Hermes profile on the same socket). Refuses to overwrite an existing key.
    pub fn rekey(&mut self, old_key: &str, new_key: &str, profile: &str) -> bool {
        let Ok(new_key) = normalize_key(new_key) else {
            return false;
        };
        if self.entries.contains_key(&new_key) {
            return false;
        }
        let Some(entry) = self.entries.remove(old_key) else {
            return false;
        };
        let profile = normalize_profile(profile);
        {
            let mut live = entry.lock();
            live.info.key = new_key.clone();
            live.info.profile = profile.clone();
            live.client.set_profile(Some(profile.as_str()));
            live.route.set_key(&new_key);
            let mut identity = live
                .identity
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            identity.key = new_key.clone();
            identity.profile = profile;
        }
        // A pending/sign-in route for either key must not override the live route installed by
        // the rekey; the moved entry owns the current route.
        self.retained_routes.remove(old_key);
        self.retained_routes.remove(&new_key);
        self.entries.insert(new_key, entry);
        true
    }

    /// Close and remove one connection. Other connections keep running. The entry's safe route
    /// (including any in-memory `RemoteSession` reference) is retained for reconnect.
    pub fn remove(&mut self, key: &str) -> bool {
        let Some(mut entry) = self.entries.remove(key) else {
            return false;
        };
        let route = entry.lock().route.clone();
        entry.shutdown();
        self.insert_retained_route(key.to_owned(), route);
        true
    }

    /// Close every connection and empty the registry.
    pub fn clear(&mut self) {
        self.retained_routes.clear();
        self.next_retained_order = 0;
        let mut entries: Vec<RegistryEntry> =
            self.entries.drain().map(|(_, entry)| entry).collect();
        for entry in &mut entries {
            entry.shutdown();
        }
    }
}

impl Drop for ConnectionRegistry {
    fn drop(&mut self) {
        self.clear();
    }
}

fn spawn_notice_forwarder(
    live: Arc<Mutex<LiveConnection>>,
    identity: Arc<RwLock<RouteIdentity>>,
    instance: u64,
    notices: Receiver<Notice>,
    sender: Sender<RoutedNotice>,
    status_tx: StatusSender,
) -> Result<JoinHandle<()>, ProtocolError> {
    std::thread::Builder::new()
        .name("hermes-notice-route".to_owned())
        .spawn(move || {
            for notice in notices {
                if matches!(notice, Notice::Closed { .. }) {
                    change_status(&live, &status_tx, |entry| {
                        if entry.info.instance == instance
                            && entry.info.status == ConnectionStatus::Ready
                        {
                            entry.info.status = ConnectionStatus::Closed;
                            true
                        } else {
                            false
                        }
                    });
                }
                let identity = identity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                if sender
                    .send(RoutedNotice {
                        key: identity.key,
                        profile: identity.profile,
                        instance,
                        notice,
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .map_err(|error| {
            ProtocolError::Transport(format!("could not spawn notice router: {error}"))
        })
}

fn spawn_supervisor(
    live: Arc<Mutex<LiveConnection>>,
    notice_tx: Arc<Mutex<Option<Sender<RoutedNotice>>>>,
    status_tx: StatusSender,
    next_instance: Arc<AtomicU64>,
    policy: Arc<Mutex<SupervisionPolicy>>,
    seed: u64,
) -> SupervisorHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new((Mutex::new(0u64), Condvar::new()));
    let stop_thread = stop.clone();
    let wake_thread = wake.clone();
    let join = std::thread::Builder::new()
        .name("hermes-connection-supervisor".to_owned())
        .spawn(move || {
            supervisor_loop(
                live,
                notice_tx,
                status_tx,
                next_instance,
                policy,
                seed,
                stop_thread,
                wake_thread,
            );
        })
        .ok();
    SupervisorHandle { stop, wake, join }
}

#[allow(clippy::too_many_arguments)]
fn supervisor_loop(
    live: Arc<Mutex<LiveConnection>>,
    notice_tx: Arc<Mutex<Option<Sender<RoutedNotice>>>>,
    status_tx: StatusSender,
    next_instance: Arc<AtomicU64>,
    policy: Arc<Mutex<SupervisionPolicy>>,
    seed: u64,
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<u64>, Condvar)>,
) {
    while !stop.load(Ordering::Acquire) {
        // Wait for the current socket to close (or a cancellation wake).
        loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            let closed = {
                let live = live.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                live.client.is_closed()
            };
            if closed {
                break;
            }
            wait_generation(&wake, &stop, Duration::from_millis(25));
        }
        // Record the drop independently of the forwarder (which may not be attached).
        change_status(&live, &status_tx, |entry| {
            if entry.client.is_closed() && entry.info.status != ConnectionStatus::Closed {
                entry.info.status = ConnectionStatus::Closed;
                true
            } else {
                false
            }
        });
        let mut attempts = 0u32;
        loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            let current_policy = *policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !current_policy.auto_reconnect {
                change_status(&live, &status_tx, |entry| {
                    if entry.client.is_closed() && entry.info.status != ConnectionStatus::Closed {
                        entry.info.status = ConnectionStatus::Closed;
                        true
                    } else {
                        false
                    }
                });
                wait_generation(&wake, &stop, Duration::from_millis(150));
                continue;
            }
            let max_attempts = current_policy.max_attempts.max(1);
            if attempts >= max_attempts {
                change_status(&live, &status_tx, |entry| {
                    if !entry.client.is_closed() {
                        return false;
                    }
                    let changed = entry.info.status != ConnectionStatus::Error
                        || entry.info.last_error.is_none();
                    entry.info.status = ConnectionStatus::Error;
                    if entry.info.last_error.is_none() {
                        entry.info.last_error =
                            Some(format!("reconnect failed after {max_attempts} attempts"));
                    }
                    changed
                });
                // Stay alive in Error, preserving the diagnostic, then start a fresh retry cycle
                // after the capped backoff (a policy change wakes the wait sooner). Remove/stop
                // still joins this thread immediately.
                wait_generation(
                    &wake,
                    &stop,
                    Duration::from_millis(current_policy.max_delay_ms.max(1)),
                );
                if stop.load(Ordering::Acquire) {
                    return;
                }
                attempts = 0;
                continue;
            }
            let next_attempt = attempts + 1;
            // Backoff before every attempt (first retry included), interruptible by
            // stop/policy changes/manual reconnect (which stops this supervisor).
            let delay = current_policy.delay(next_attempt, seed);
            wait_generation(&wake, &stop, delay);
            if stop.load(Ordering::Acquire) {
                return;
            }
            let current_policy = *policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !current_policy.auto_reconnect {
                continue;
            }
            attempts = next_attempt;
            change_status(&live, &status_tx, |entry| {
                if entry.info.status == ConnectionStatus::Connecting {
                    false
                } else {
                    entry.info.status = ConnectionStatus::Connecting;
                    true
                }
            });
            let (endpoint, profile, client_identity, key) = {
                let live = live.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                (
                    live.route.endpoint().clone(),
                    live.info.profile.clone(),
                    live.client_identity.clone(),
                    live.info.key.clone(),
                )
            };
            let target = match resolve_target(&endpoint) {
                Ok(target) => target,
                Err(error) => {
                    record_reconnect_failure(&live, &status_tx, safe_error(&error));
                    continue;
                }
            };
            match GatewayClient::connect(target, client_identity) {
                Ok(mut connection) => {
                    if stop.load(Ordering::Acquire) {
                        drop(connection);
                        return;
                    }
                    connection.client.set_profile(Some(profile.as_str()));
                    let instance = next_instance.fetch_add(1, Ordering::Relaxed).max(1);
                    let host = connection.target.display_host.clone();
                    let capabilities = connection.capabilities.clone();
                    let new_client = connection.client.clone();
                    let sender = notice_tx
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clone();
                    let notices = if sender.is_some() {
                        connection.take_notices()
                    } else {
                        None
                    };
                    let live_arc_for_forwarder = live.clone();
                    let old = {
                        let mut live = live.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        if stop.load(Ordering::Acquire) {
                            drop(live);
                            drop(connection);
                            return;
                        }
                        let old_owned = live.owned.replace(connection);
                        let old_forwarder = live.forwarder.take();
                        let mut route = live.route.clone();
                        route.set_instance(instance);
                        live.route = route.clone();
                        let identity = Arc::new(RwLock::new(RouteIdentity {
                            key: key.clone(),
                            profile: profile.clone(),
                        }));
                        live.identity = identity.clone();
                        live.client = new_client;
                        live.info = ConnectionInfo {
                            key: key.clone(),
                            profile: profile.clone(),
                            host,
                            origin: route.origin(),
                            local_http_available: route.has_local_http(),
                            remote_session: route.remote_session().is_some(),
                            status: ConnectionStatus::Ready,
                            capabilities,
                            instance,
                            last_error: None,
                        };
                        if let (Some(sender), Some(notices)) = (sender, notices) {
                            let owner = live_arc_for_forwarder.clone();
                            if let Ok(handle) = spawn_notice_forwarder(
                                owner,
                                identity,
                                instance,
                                notices,
                                sender,
                                status_tx.clone(),
                            ) {
                                live.forwarder = Some(handle);
                            }
                        }
                        (old_owned, old_forwarder)
                    };
                    drop(old.0);
                    if let Some(forwarder) = old.1 {
                        let _ = forwarder.join();
                    }
                    // The entry is Ready now; publish the installed state.
                    change_status(&live, &status_tx, |_| true);
                    break;
                }
                Err(error) => {
                    let message = safe_error(&error);
                    record_reconnect_failure(&live, &status_tx, message);
                    // if cancelled during dial, stop after this failed attempt
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                }
            }
        }
    }
}

fn record_reconnect_failure(
    live: &Arc<Mutex<LiveConnection>>,
    status_tx: &StatusSender,
    message: String,
) {
    change_status(live, status_tx, |entry| {
        entry.info.status = ConnectionStatus::Error;
        entry.info.last_error = Some(message);
        true
    });
}

fn wait_generation(wake: &Arc<(Mutex<u64>, Condvar)>, stop: &Arc<AtomicBool>, timeout: Duration) {
    let (lock, cvar) = &**wake;
    let generation = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if stop.load(Ordering::Acquire) {
        return;
    }
    let generation_after = *generation;
    let _ = cvar.wait_timeout_while(generation, timeout, |current| {
        *current == generation_after && !stop.load(Ordering::Acquire)
    });
}

fn safe_error(error: &ProtocolError) -> String {
    match error {
        ProtocolError::Auth(_) => "authentication required or rejected".to_owned(),
        ProtocolError::Timeout | ProtocolError::HandshakeTimeout => {
            "gateway connection timed out".to_owned()
        }
        ProtocolError::Disconnected(_) => "gateway connection closed".to_owned(),
        ProtocolError::Transport(_) => "gateway unreachable".to_owned(),
        ProtocolError::Handshake(_) => "gateway handshake failed".to_owned(),
        ProtocolError::AttachSpawn { .. }
        | ProtocolError::AttachFailed { .. }
        | ProtocolError::AttachNotReady { .. } => "local gateway unavailable".to_owned(),
        ProtocolError::Config(_) => "connection configuration is invalid".to_owned(),
        ProtocolError::Rejected(_) => "gateway rejected the connection".to_owned(),
        ProtocolError::Rpc { code, .. } => format!("gateway error {code}"),
        ProtocolError::InvalidFrame(_) => "invalid gateway response".to_owned(),
        ProtocolError::HostTerminal(_) => "host terminal unavailable".to_owned(),
        ProtocolError::ConfirmationRequired { .. } => {
            "connection response requires confirmation".to_owned()
        }
    }
}

fn mix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn fresh_seed() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    mix64(now ^ u64::from(std::process::id()))
}

fn normalize_key(key: &str) -> Result<String, ProtocolError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(ProtocolError::Config(
            "gateway connection key must not be empty".to_owned(),
        ));
    }
    Ok(key.to_owned())
}

fn normalize_profile(profile: &str) -> String {
    let profile = profile.trim();
    if profile.is_empty() {
        "default".to_owned()
    } else {
        profile.to_owned()
    }
}
