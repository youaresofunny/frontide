use std::{
    collections::BTreeMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use frontide_net_proto::{
    CapabilityFlags, ChecksumKind, FogPolicy, FrameCommand, PROTOCOL_VERSION,
};
use frontide_net_server::runtime::{
    AuthorityConfig, AuthorityHandshakeConfig, AuthorityRuntime, AuthoritySessionConfig, FogFilter,
    TransportError as AuthorityTransportError, UdpAuthorityChannel,
};
use frontide_sim_bridge::snapshot::{SnapshotCaptureError, SnapshotData, SnapshotProducer};
use thiserror::Error;
use tracing::info;

const DEFAULT_SNAPSHOT_STORE_LIMIT: usize = 128;
const DEFAULT_SNAPSHOT_CHUNK_SIZE: usize = 8 * 1024;
const DEFAULT_AUTHORITY_NONCE: u64 = 0xfeed_cafe_dead_beef;

#[derive(Debug, Error)]
pub enum AuthorityError {
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    Parse(String),
    #[error(transparent)]
    Transport(#[from] AuthorityTransportError),
    #[error("{0}")]
    Simulation(String),
    #[error("{0}")]
    Mutex(String),
    #[error("{0}")]
    Snapshot(String),
}

#[derive(Clone, Debug)]
pub struct NetAuthoritySettings {
    pub bind_addr: SocketAddr,
    pub peers: Vec<(u32, SocketAddr)>,
    pub sim_tick_rate: u16,
    pub grace_ticks: u32,
    pub max_window: u32,
    pub max_credit: u32,
    pub snapshot_interval: u16,
    pub state_hash_interval: u32,
    pub input_lead: u8,
    pub snapshot_store_limit: usize,
    pub snapshot_chunk_size: usize,
    pub authority_nonce: u64,
    pub fog_policy: FogPolicy,
}

impl NetAuthoritySettings {
    pub fn from_cli_args<I, S>(args: I) -> Result<Self, AuthorityError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        if args.is_empty() {
            return Err(AuthorityError::Usage(
                "expected optional flags followed by bind address and one or more session@addr pairs"
                    .to_string(),
            ));
        }

        let mut idx = 0usize;
        let mut grace_override: Option<u32> = None;
        let mut input_lead_override: Option<u8> = None;
        let mut state_hash_override: Option<u32> = None;
        let mut fog_policy = FogPolicy::FullVisibility;

        while idx < args.len() {
            match args[idx].as_str() {
                "--grace" => {
                    idx += 1;
                    let value = args.get(idx).ok_or_else(|| {
                        AuthorityError::Usage("--grace requires a tick value".to_string())
                    })?;
                    let parsed = value.parse::<u32>().map_err(|err| {
                        AuthorityError::Parse(format!("invalid --grace value: {err}"))
                    })?;
                    grace_override = Some(parsed);
                    idx += 1;
                }
                "--input-lead" => {
                    idx += 1;
                    let value = args.get(idx).ok_or_else(|| {
                        AuthorityError::Usage("--input-lead requires a tick value".to_string())
                    })?;
                    let parsed = value.parse::<u32>().map_err(|err| {
                        AuthorityError::Parse(format!("invalid --input-lead value: {err}"))
                    })?;
                    if !(1..=u32::from(u8::MAX)).contains(&parsed) {
                        return Err(AuthorityError::Parse(
                            "--input-lead must be between 1 and 255".to_string(),
                        ));
                    }
                    input_lead_override = Some(parsed as u8);
                    idx += 1;
                }
                "--state-hash-interval" => {
                    idx += 1;
                    let value = args.get(idx).ok_or_else(|| {
                        AuthorityError::Usage(
                            "--state-hash-interval requires a tick value (0 to disable)"
                                .to_string(),
                        )
                    })?;
                    let parsed = value.parse::<u32>().map_err(|err| {
                        AuthorityError::Parse(format!("invalid --state-hash-interval value: {err}"))
                    })?;
                    state_hash_override = Some(parsed);
                    idx += 1;
                }
                "--fog" => {
                    idx += 1;
                    let value = args.get(idx).ok_or_else(|| {
                        AuthorityError::Usage("--fog requires 'full' or 'secure'".to_string())
                    })?;
                    fog_policy = match value.as_str() {
                        "full" => FogPolicy::FullVisibility,
                        "secure" => FogPolicy::FogSecure,
                        other => {
                            return Err(AuthorityError::Usage(format!(
                                "unknown fog policy '{other}' (expected 'full' or 'secure')"
                            )))
                        }
                    };
                    idx += 1;
                }
                token if token.starts_with('-') => {
                    return Err(AuthorityError::Usage(format!(
                        "unrecognised flag '{token}'"
                    )));
                }
                _ => break,
            }
        }

        let remaining = args.get(idx..).unwrap_or(&[]);
        if remaining.len() < 2 {
            return Err(AuthorityError::Usage(
                "expected bind address followed by one or more session@addr pairs".to_string(),
            ));
        }

        let bind_addr: SocketAddr = remaining[0]
            .parse()
            .map_err(|err| AuthorityError::Parse(format!("invalid bind address: {err}")))?;

        let mut peers = Vec::new();
        for entry in &remaining[1..] {
            let Some((session_raw, addr_raw)) = entry.split_once('@') else {
                return Err(AuthorityError::Parse(format!(
                    "invalid peer definition '{entry}', expected <session@addr>"
                )));
            };
            let session_id = session_raw
                .parse::<u32>()
                .map_err(|err| AuthorityError::Parse(format!("invalid session id: {err}")))?;
            let addr = addr_raw
                .parse::<SocketAddr>()
                .map_err(|err| AuthorityError::Parse(format!("invalid peer address: {err}")))?;
            peers.push((session_id, addr));
        }

        if peers.is_empty() {
            return Err(AuthorityError::Usage(
                "server requires at least one peer definition".to_string(),
            ));
        }

        let input_lead = input_lead_override.unwrap_or(2);
        let grace_ticks = grace_override
            .unwrap_or(u32::from(input_lead))
            .max(u32::from(input_lead));
        let state_hash_interval = state_hash_override.unwrap_or(60);

        Ok(Self {
            bind_addr,
            peers,
            sim_tick_rate: 20,
            grace_ticks,
            max_window: 64,
            max_credit: 32,
            snapshot_interval: 30,
            state_hash_interval,
            input_lead,
            snapshot_store_limit: DEFAULT_SNAPSHOT_STORE_LIMIT,
            snapshot_chunk_size: DEFAULT_SNAPSHOT_CHUNK_SIZE,
            authority_nonce: DEFAULT_AUTHORITY_NONCE,
            fog_policy,
        })
    }

    pub fn session_configs(&self) -> Vec<AuthoritySessionConfig> {
        self.peers
            .iter()
            .enumerate()
            .map(|(idx, (session_id, _))| AuthoritySessionConfig {
                session_id: *session_id,
                player_id: u8::try_from(idx).unwrap_or(0),
            })
            .collect()
    }

    pub fn session_count(&self) -> usize {
        self.peers.len()
    }
}

pub trait AuthoritySim {
    fn prepare(&mut self) {}
    fn apply_commands(&mut self, tick: u32, commands: &[FrameCommand]) -> Result<(), String>;
    fn run_tick(&mut self);
    fn snapshot_payload(&mut self, tick: u32, tick_rate: u32) -> Vec<u8>;

    /// Optional hook allowing the host to provide a canonical world hash per tick.
    fn world_hash(&mut self) -> Option<(u32, u64)> {
        None
    }

    /// Optional hook to provide a fog filter used when `FogPolicy::FogSecure` is active.
    fn fog_filter(
        &mut self,
        _sessions: &[AuthoritySessionConfig],
        _chunk_size: usize,
    ) -> Option<Box<dyn FogFilter>> {
        None
    }
}

pub struct FrontideAuthorityApp<S>
where
    S: AuthoritySim,
{
    settings: NetAuthoritySettings,
    sim: S,
}

impl<S> FrontideAuthorityApp<S>
where
    S: AuthoritySim,
{
    pub fn new(settings: NetAuthoritySettings, mut sim: S) -> Self {
        sim.prepare();
        Self { settings, sim }
    }

    pub fn run(self) -> Result<(), AuthorityError> {
        AuthorityRunner::new(self.settings, self.sim)?.run()
    }
}

struct AuthorityRunner<S>
where
    S: AuthoritySim,
{
    runtime: AuthorityRuntime<UdpAuthorityChannel>,
    sim: S,
    settings: NetAuthoritySettings,
    snapshot_cache: Arc<Mutex<SnapshotCache>>,
    tick_rate: u32,
    authority_tick: u32,
    handshake_reported: bool,
}

impl<S> AuthorityRunner<S>
where
    S: AuthoritySim,
{
    fn new(settings: NetAuthoritySettings, mut sim: S) -> Result<Self, AuthorityError> {
        let channel = UdpAuthorityChannel::new(settings.bind_addr, settings.peers.clone())?;

        let capabilities = if matches!(settings.fog_policy, FogPolicy::FogSecure) {
            CapabilityFlags::FOG_SECURE
        } else {
            CapabilityFlags::NONE
        };

        let handshake_cfg = AuthorityHandshakeConfig {
            protocol_version: PROTOCOL_VERSION,
            sim_tick_rate: settings.sim_tick_rate,
            command_schema_crc: 0,
            checksum_kind: ChecksumKind::Xxh3,
            fog_policy: settings.fog_policy,
            capabilities,
            input_lead: settings.input_lead,
            snapshot_interval: settings.snapshot_interval,
            state_hash_interval: settings.state_hash_interval as u16,
            authority_nonce: settings.authority_nonce,
        };

        let authority_cfg = AuthorityConfig {
            start_tick: 0,
            grace_ticks: settings.grace_ticks,
            max_window: settings.max_window,
            max_credit: settings.max_credit,
            sessions: settings.session_configs(),
            handshake: handshake_cfg,
            state_hash_interval: settings.state_hash_interval,
        };

        let snapshot_cache = Arc::new(Mutex::new(SnapshotCache::new(
            settings.snapshot_store_limit,
        )));
        let producer = Box::new(CacheSnapshotProducer::new(
            snapshot_cache.clone(),
            settings.snapshot_chunk_size,
        ));
        let fog_filter = if matches!(settings.fog_policy, FogPolicy::FogSecure) {
            sim.fog_filter(&authority_cfg.sessions, settings.snapshot_chunk_size)
        } else {
            None
        };

        let runtime = AuthorityRuntime::with_snapshot_and_fog(
            authority_cfg,
            channel,
            Some(producer),
            fog_filter,
        )?;

        info!(
            bind = %settings.bind_addr,
            sessions = settings.session_count(),
            input_lead = settings.input_lead,
            grace = settings.grace_ticks,
            max_window = settings.max_window,
            snapshot_interval = settings.snapshot_interval,
            fog = ?settings.fog_policy,
            "configured authority runtime"
        );

        let tick_rate = u32::from(settings.sim_tick_rate);

        Ok(Self {
            runtime,
            sim,
            settings,
            snapshot_cache,
            tick_rate,
            authority_tick: 0,
            handshake_reported: false,
        })
    }

    fn run(mut self) -> Result<(), AuthorityError> {
        let tick_duration = Duration::from_secs_f64(1.0 / f64::from(self.tick_rate));
        let mut next_deadline = Instant::now();

        loop {
            self.runtime.poll_incoming()?;

            if self.runtime.ready_sessions() < self.settings.session_count() {
                if !self.handshake_reported {
                    info!(
                        session_count = self.settings.session_count(),
                        "waiting for sessions to complete handshake"
                    );
                    self.handshake_reported = true;
                }
                thread::sleep(Duration::from_millis(10));
                continue;
            } else if self.handshake_reported {
                info!("all sessions completed handshake");
                self.handshake_reported = false;
            }

            let now = Instant::now();
            if now < next_deadline {
                thread::sleep(next_deadline - now);
            }
            next_deadline += tick_duration;

            if self.step()? {
                continue;
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn step(&mut self) -> Result<bool, AuthorityError> {
        let target_tick = self.authority_tick.saturating_add(1);
        let mut frames = self.runtime.seal_ready_frames(target_tick);
        if frames.is_empty() {
            return Ok(false);
        }

        for frame in frames.iter_mut() {
            self.sim
                .apply_commands(frame.tick, &frame.commands)
                .map_err(AuthorityError::Simulation)?;
            self.sim.run_tick();

            if let Some((hash_tick, hash)) = self.sim.world_hash() {
                if hash_tick == frame.tick {
                    frame.state_hash = Some(hash);
                }
            }

            let payload = self.sim.snapshot_payload(frame.tick, self.tick_rate);
            let mut cache = self
                .snapshot_cache
                .lock()
                .map_err(|err| AuthorityError::Mutex(err.to_string()))?;
            cache.insert(frame.tick, payload);
        }

        self.runtime.broadcast_sealed_frames(&mut frames)?;
        self.runtime.finalize_broadcast()?;

        for frame in &frames {
            if frame.commands.is_empty() && frame.state_hash.is_none() {
                continue;
            }
            let hash = frame
                .state_hash
                .map(|value| format!("{value:016x}"))
                .unwrap_or_else(|| "-".to_string());
            info!(
                tick = frame.tick,
                commands = frame.commands.len(),
                missing = frame.missing_players.len(),
                state_hash = hash,
                "sealed frame"
            );
        }

        self.authority_tick = target_tick;
        Ok(true)
    }
}

#[derive(Default, Debug)]
struct SnapshotCache {
    entries: BTreeMap<u32, Vec<u8>>,
    limit: usize,
}

impl SnapshotCache {
    fn new(limit: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            limit,
        }
    }

    fn insert(&mut self, tick: u32, payload: Vec<u8>) {
        self.entries.insert(tick, payload);
        while self.entries.len() > self.limit {
            let first = self.entries.first_key_value().map(|(k, _)| *k);
            if let Some(key) = first {
                self.entries.remove(&key);
            } else {
                break;
            }
        }
    }

    fn snapshot(&self, tick: u32) -> Option<Vec<u8>> {
        self.entries.get(&tick).cloned()
    }
}

#[derive(Debug)]
struct CacheSnapshotProducer {
    cache: Arc<Mutex<SnapshotCache>>,
    chunk_size: usize,
}

impl CacheSnapshotProducer {
    fn new(cache: Arc<Mutex<SnapshotCache>>, chunk_size: usize) -> Self {
        Self { cache, chunk_size }
    }
}

impl SnapshotProducer for CacheSnapshotProducer {
    fn capture_snapshot(&mut self, base_tick: u32) -> Result<SnapshotData, SnapshotCaptureError> {
        let cache = self
            .cache
            .lock()
            .map_err(|err| SnapshotCaptureError::Access(err.to_string()))?;
        let Some(payload) = cache.snapshot(base_tick) else {
            return Err(SnapshotCaptureError::Access(format!(
                "no snapshot available for tick {}",
                base_tick
            )));
        };
        if payload.is_empty() {
            return Err(SnapshotCaptureError::Empty);
        }
        let mut chunks = Vec::new();
        let chunk_size = self.chunk_size.max(1);
        for chunk in payload.chunks(chunk_size) {
            chunks.push(chunk.to_vec());
        }
        Ok(SnapshotData { base_tick, chunks })
    }
}
