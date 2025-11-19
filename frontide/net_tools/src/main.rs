use std::collections::HashMap;
use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, Context, Result};
use frontide_net_proto::{CapabilityFlags, ChecksumKind, FogPolicy, Packet, PROTOCOL_VERSION};
use frontide_net_runtime::{
    transport::{
        ClientChannel, ClientEndpoint, TransportError as ClientTransportError, UdpClientChannel,
    },
    ConnectCfg, HandshakeCfg, RuntimeError, SessionId,
};
use frontide_net_server::runtime::{
    AuthorityChannel, AuthorityConfig, AuthorityHandshakeConfig, AuthorityRuntime,
    AuthoritySessionConfig, TransportError as ServerTransportError, UdpAuthorityChannel,
};

mod chaos;
mod metrics;
mod pcap;

use metrics::MetricsSink;
use pcap::PcapRecorder;
fn main() -> Result<()> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return Ok(());
    }

    let command = args.remove(0);
    match command.as_str() {
        "client" => run_nsnm_client(&args),
        "server" => run_nsnm_server(&args),
        "chaos" => run_nsnm_chaos(&args),
        other => {
            eprintln!("unknown command '{other}'");
            print_usage();
            Ok(())
        }
    }
}

fn run_nsnm_client(args: &[String]) -> Result<()> {
    if args.len() < 3 {
        eprintln!("nsnm client usage: frontide-net-tools client <session_id> <bind_addr> <remote_addr> [ticks]");
        return Ok(());
    }

    let session_id = args[0]
        .parse::<u32>()
        .context("failed to parse session id")?;
    let bind_addr = args[1]
        .parse::<SocketAddr>()
        .context("invalid bind address")?;
    let remote_addr = args[2]
        .parse::<SocketAddr>()
        .context("invalid remote address")?;

    let mut arg_index = 3;
    let mut max_ticks = default_tick_budget();
    if args.len() > 3 && !args[3].contains('=') {
        max_ticks = args[3].parse::<u32>().context("invalid tick count")?.max(1);
        arg_index = 4;
    }

    let mut metrics_path: Option<PathBuf> = None;
    let mut pcap_path: Option<PathBuf> = None;

    for arg in &args[arg_index..] {
        if let Some((key, value)) = arg.split_once('=') {
            match key {
                "ticks" => {
                    max_ticks = value.parse::<u32>().context("invalid tick count")?.max(1);
                }
                "metrics" => metrics_path = Some(PathBuf::from(value)),
                "pcap" => pcap_path = Some(PathBuf::from(value)),
                other => return Err(anyhow!("unknown client option '{other}'")),
            }
        } else if !arg.is_empty() {
            return Err(anyhow!(
                "unexpected argument '{arg}' (expected key=value options after tick count)"
            ));
        }
    }

    println!(
        "[client] starting session={} bind={} remote={} ticks={}",
        session_id, bind_addr, remote_addr, max_ticks
    );

    let raw_channel = UdpClientChannel::new(bind_addr, remote_addr)
        .map_err(|err| map_client_error(err, "udp"))?;
    let local_addr = raw_channel
        .local_addr()
        .map_err(|err| map_client_error(ClientTransportError::Io(err), "local_addr"))?;
    let pcap = match pcap_path {
        Some(path) => {
            Some(PcapRecorder::create(path).context("failed to initialise client PCAP recorder")?)
        }
        None => None,
    };
    let channel = InstrumentedClientChannel::new(raw_channel, pcap, local_addr, remote_addr);

    let mut metrics = metrics_path
        .map(|path| MetricsSink::create(path).context("failed to create client metrics sink"))
        .transpose()?;

    let mut handshake = HandshakeCfg::default();
    handshake.max_window = 64;
    handshake.grace_ticks = 1;
    handshake.input_lead = 1;
    handshake.client_tag = format!("net-tools-client-{}", session_id);
    handshake.client_nonce = session_id as u64;
    let cfg = ConnectCfg {
        session_id: SessionId(session_id),
        start_tick: 0,
        input_lead: 1,
        max_window: 64,
        max_credit: 32,
        handshake,
    };

    let mut endpoint = ClientEndpoint::new(cfg.clone(), channel);
    let mut next_submit_tick = cfg.start_tick + cfg.input_lead;
    let mut progress_tick = cfg.start_tick;
    let mut submitted = 0u32;
    let mut handshake_ready = false;

    let tick_period = Duration::from_millis(50);
    let mut next_tick_deadline = Instant::now();

    while submitted < max_ticks {
        endpoint
            .tick()
            .map_err(|err| map_client_error(err, "tick loop"))?;

        if !handshake_ready && endpoint.runtime().is_ready() {
            handshake_ready = true;
            println!("[client] handshake complete; awaiting authoritative frames");
        }

        let frames = endpoint.poll_authoritative_frames();
        if !frames.is_empty() {
            for frame in frames {
                println!(
                    "[client] frame {} received ({} commands)",
                    frame.frame_tick,
                    frame.commands.len()
                );
                progress_tick = frame.frame_tick;
            }
            endpoint.advance_window(progress_tick);
        }

        if let Some(metrics) = metrics.as_mut() {
            metrics
                .record_client_ready(cfg.session_id.0, handshake_ready)
                .context("failed to record client readiness metrics")?;
            if handshake_ready {
                metrics
                    .record_client_stats(cfg.session_id.0, &endpoint.stats())
                    .context("failed to record client metrics")?;
            }
        }

        let now = Instant::now();
        if now >= next_tick_deadline {
            if !handshake_ready {
                next_tick_deadline = now + Duration::from_millis(10);
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            let payload = format!("cmd:{}", next_submit_tick).into_bytes();
            match endpoint.submit_local_cmds(next_submit_tick, vec![payload]) {
                Ok(()) => {
                    println!("[client] submitted tick {}", next_submit_tick);
                    submitted += 1;
                    next_submit_tick = next_submit_tick.saturating_add(1);
                }
                Err(RuntimeError::TickBeforeLead { .. }) => {
                    // Not ready yet; wait for additional frames.
                }
                Err(RuntimeError::HandshakeNotReady) => {
                    // Handshake still syncing; try again on next tick.
                }
                Err(err) => {
                    eprintln!(
                        "[client] failed to submit tick {}: {}",
                        next_submit_tick, err
                    );
                    thread::sleep(Duration::from_millis(10));
                }
            }
            next_tick_deadline = now + tick_period;
        } else {
            thread::sleep(Duration::from_millis(2));
        }
    }

    println!("[client] finished after {} submissions", submitted);
    Ok(())
}

fn run_nsnm_server(args: &[String]) -> Result<()> {
    if args.len() < 2 {
        eprintln!(
            "nsnm server usage: frontide-net-tools server <bind_addr> <session@addr> [session@addr ...] [ticks] [hash=<interval>]"
        );
        return Ok(());
    }

    let bind_addr = args[0]
        .parse::<SocketAddr>()
        .context("invalid bind address")?;

    let mut peers = Vec::new();
    let mut max_ticks = None;
    let mut state_hash_interval = None;
    let mut metrics_path: Option<PathBuf> = None;
    let mut pcap_path: Option<PathBuf> = None;

    for arg in &args[1..] {
        if let Some((session_raw, addr_raw)) = arg.split_once('@') {
            let session_id = session_raw
                .parse::<u32>()
                .context("invalid session id in peer definition")?;
            let addr = addr_raw
                .parse::<SocketAddr>()
                .context("invalid peer address")?;
            peers.push((session_id, addr));
            continue;
        }
        if let Some(value) = arg.strip_prefix("hash=") {
            let interval = value
                .parse::<u32>()
                .context("invalid state-hash interval")?;
            state_hash_interval = Some(interval.min(u16::MAX as u32));
            continue;
        }
        if let Some((key, value)) = arg.split_once('=') {
            match key {
                "ticks" => {
                    max_ticks = Some(value.parse::<u32>().context("invalid tick count")?.max(1));
                }
                "metrics" => metrics_path = Some(PathBuf::from(value)),
                "pcap" => pcap_path = Some(PathBuf::from(value)),
                other => {
                    return Err(anyhow!(
                        "unexpected option '{other}' (expected ticks=, metrics=, or pcap=)"
                    ))
                }
            }
            continue;
        }
        if max_ticks.is_none() {
            max_ticks = Some(arg.parse::<u32>().context("invalid tick count")?.max(1));
        } else {
            return Err(anyhow!(
                "unexpected argument '{arg}' (provide peers as <session@addr>)"
            ));
        }
    }

    if peers.is_empty() {
        return Err(anyhow!("server requires at least one peer definition"));
    }

    let max_ticks = max_ticks.unwrap_or_else(default_tick_budget);

    println!(
        "[server] starting bind={} peers={} ticks={}",
        bind_addr,
        peers.len(),
        max_ticks
    );

    let raw_channel =
        UdpAuthorityChannel::new(bind_addr, peers.clone()).map_err(|err| map_server_error(err))?;
    let bind_addr_actual = raw_channel
        .local_addr()
        .map_err(|err| map_server_error(ServerTransportError::Io(err)))?;
    let peer_lookup: HashMap<u32, SocketAddr> = peers
        .iter()
        .map(|(session, addr)| (*session, *addr))
        .collect();
    let pcap = match pcap_path {
        Some(path) => {
            Some(PcapRecorder::create(path).context("failed to initialise server PCAP recorder")?)
        }
        None => None,
    };
    let channel =
        InstrumentedAuthorityChannel::new(raw_channel, pcap, bind_addr_actual, peer_lookup);

    let mut metrics = metrics_path
        .map(|path| MetricsSink::create(path).context("failed to create server metrics sink"))
        .transpose()?;

    let sessions: Vec<AuthoritySessionConfig> = peers
        .iter()
        .enumerate()
        .map(|(idx, (session_id, _))| AuthoritySessionConfig {
            session_id: *session_id,
            player_id: u8::try_from(idx).expect("player index fits in u8"),
        })
        .collect();

    let state_hash_interval = state_hash_interval.unwrap_or(0);

    let handshake_cfg = AuthorityHandshakeConfig {
        protocol_version: PROTOCOL_VERSION,
        sim_tick_rate: 20,
        command_schema_crc: 0,
        checksum_kind: ChecksumKind::Xxh3,
        fog_policy: FogPolicy::FullVisibility,
        capabilities: CapabilityFlags::NONE,
        input_lead: 1,
        snapshot_interval: 0,
        state_hash_interval: state_hash_interval as u16,
        authority_nonce: 0xfeed_face_u64,
    };

    let config = AuthorityConfig {
        start_tick: 0,
        grace_ticks: 1,
        max_window: 64,
        max_credit: 32,
        sessions,
        handshake: handshake_cfg,
        state_hash_interval,
    };

    let mut runtime = AuthorityRuntime::new(config, channel).map_err(map_server_error)?;

    if runtime.session_count() > 0 {
        println!(
            "[server] waiting for {} session(s) to complete handshake...",
            runtime.session_count()
        );
        while runtime.ready_sessions() < runtime.session_count() {
            runtime
                .poll_incoming()
                .map_err(|err| map_server_error(err))?;
            thread::sleep(Duration::from_millis(10));
        }
        println!("[server] all sessions completed handshake");
    }

    let tick_period = Duration::from_millis(50);
    let mut next_tick_deadline = Instant::now();
    let mut authority_tick: u32 = 0;
    let mut iterations: u32 = 0;

    while iterations < max_ticks {
        runtime
            .poll_incoming()
            .map_err(|err| map_server_error(err))?;

        let now = Instant::now();
        if now >= next_tick_deadline {
            runtime
                .broadcast(authority_tick)
                .map_err(|err| map_server_error(err))?;
            println!("[server] broadcast tick {}", authority_tick);
            authority_tick = authority_tick.saturating_add(1);
            iterations += 1;
            next_tick_deadline = now + tick_period;
        } else {
            thread::sleep(Duration::from_millis(2));
        }

        if let Some(metrics) = metrics.as_mut() {
            metrics
                .record_authority_stats(&runtime.stats())
                .context("failed to record authority metrics")?;
        }
    }

    println!(
        "[server] finished after broadcasting {} ticks",
        authority_tick
    );
    Ok(())
}

fn run_nsnm_chaos(args: &[String]) -> Result<()> {
    use chaos::{
        apply_client_start_ticks, make_authority_sessions, make_client_configs, ChaosConfig,
        ChaosInstrumentation,
    };

    let mut chaos_cfg = ChaosConfig::default();
    let mut chaos_metrics_path: Option<PathBuf> = None;
    let mut chaos_pcap_path: Option<PathBuf> = None;

    let mut client_handshake = HandshakeCfg::default();
    client_handshake.max_window = 64;
    client_handshake.grace_ticks = 1;
    client_handshake.input_lead = 2;
    client_handshake.client_tag = "net-tools-chaos".to_string();

    let mut base_client_cfg = ConnectCfg {
        session_id: SessionId(1),
        start_tick: 0,
        input_lead: 2,
        max_window: 64,
        max_credit: 32,
        handshake: client_handshake.clone(),
    };

    let mut authority_handshake = AuthorityHandshakeConfig {
        protocol_version: PROTOCOL_VERSION,
        sim_tick_rate: 20,
        command_schema_crc: 0,
        checksum_kind: ChecksumKind::Xxh3,
        fog_policy: FogPolicy::FullVisibility,
        capabilities: CapabilityFlags::NONE,
        input_lead: client_handshake.input_lead,
        snapshot_interval: 0,
        state_hash_interval: 0,
        authority_nonce: 0xfeed_dead_cafe_beef,
    };

    let mut authority_grace: u32 = 1;
    let mut authority_max_window: u32 = 64;
    let mut authority_max_credit: u32 = 32;
    let mut session_start = base_client_cfg.session_id.0;

    for arg in args {
        if let Some((key, value)) = arg.split_once('=') {
            match key.to_ascii_lowercase().as_str() {
                "ticks" => chaos_cfg.ticks = value.parse::<u32>().context("invalid ticks value")?,
                "clients" => {
                    let count = value.parse::<usize>().context("invalid client count")?;
                    if count == 0 {
                        return Err(anyhow!("clients must be greater than zero"));
                    }
                    chaos_cfg.clients = count;
                }
                "loss" => chaos_cfg.loss_percent = parse_percent(value)?,
                "jitter" => chaos_cfg.jitter_ms = value.parse::<u32>().context("invalid jitter")?,
                "reorder" => chaos_cfg.reorder_percent = parse_percent(value)?,
                "reorder_window" => {
                    chaos_cfg.reorder_window_ms =
                        value.parse::<u32>().context("invalid reorder_window")?
                }
                "seed" => chaos_cfg.seed = parse_seed(value)?,
                "joins" => chaos_cfg.client_start_ticks = parse_start_ticks(value)?,
                "input_lead" => {
                    let lead = value.parse::<u32>().context("invalid input_lead")?;
                    if lead == 0 {
                        return Err(anyhow!("input_lead must be at least 1"));
                    }
                    base_client_cfg.input_lead = lead;
                    client_handshake.input_lead =
                        u8::try_from(lead).context("input_lead exceeds protocol limits")?;
                    base_client_cfg.handshake.input_lead = client_handshake.input_lead;
                    authority_handshake.input_lead = client_handshake.input_lead;
                }
                "max_window" => {
                    let window = value.parse::<u32>().context("invalid max_window")?;
                    base_client_cfg.max_window = window;
                    client_handshake.max_window =
                        u16::try_from(window).context("max_window exceeds protocol limits")?;
                    base_client_cfg.handshake.max_window = client_handshake.max_window;
                    authority_max_window = window;
                }
                "max_credit" => {
                    let credit = value.parse::<u32>().context("invalid max_credit")?;
                    base_client_cfg.max_credit = credit;
                    authority_max_credit = credit;
                }
                "snapshot" => {
                    let interval = value
                        .parse::<u16>()
                        .context("invalid snapshot interval value")?;
                    client_handshake.snapshot_interval = interval;
                    base_client_cfg.handshake.snapshot_interval = interval;
                    authority_handshake.snapshot_interval = interval;
                }
                "grace" => {
                    let grace = value.parse::<u16>().context("invalid grace ticks")?;
                    client_handshake.grace_ticks = grace;
                    base_client_cfg.handshake.grace_ticks = grace;
                    authority_grace = u32::from(grace);
                }
                "fog" => {
                    let policy = match value.to_ascii_lowercase().as_str() {
                        "full" => FogPolicy::FullVisibility,
                        "secure" => FogPolicy::FogSecure,
                        other => {
                            return Err(anyhow!(
                                "unknown fog policy '{other}' (expected 'full' or 'secure')"
                            ))
                        }
                    };
                    client_handshake.fog_policy = policy;
                    client_handshake.capabilities = if matches!(policy, FogPolicy::FogSecure) {
                        CapabilityFlags::FOG_SECURE
                    } else {
                        CapabilityFlags::NONE
                    };
                    authority_handshake.fog_policy = policy;
                    authority_handshake.capabilities = client_handshake.capabilities;
                }
                "session_start" => {
                    session_start = value.parse::<u32>().context("invalid session_start")?;
                    base_client_cfg.session_id = SessionId(session_start);
                }
                "metrics" => chaos_metrics_path = Some(PathBuf::from(value)),
                "pcap" => chaos_pcap_path = Some(PathBuf::from(value)),
                other => return Err(anyhow!("unknown chaos parameter '{other}'")),
            }
        } else if matches!(arg.as_str(), "-h" | "--help" | "help") {
            print_chaos_usage();
            return Ok(());
        } else {
            return Err(anyhow!(
                "invalid chaos argument '{arg}' (expected key=value pairs)"
            ));
        }
    }

    if chaos_cfg.clients == 0 {
        chaos_cfg.clients = 1;
    }

    let client_count = chaos_cfg.clients;
    apply_client_start_ticks(&mut chaos_cfg, client_count);
    base_client_cfg.handshake = client_handshake.clone();

    let mut connect_cfgs = make_client_configs(&base_client_cfg, chaos_cfg.clients);
    for cfg in &mut connect_cfgs {
        cfg.handshake = client_handshake.clone();
        cfg.handshake.client_tag = format!("chaos-client-{}", cfg.session_id.0);
        cfg.handshake.client_nonce = chaos_cfg.seed.wrapping_add(u64::from(cfg.session_id.0));
    }

    let session_zero = connect_cfgs
        .first()
        .map(|cfg| cfg.session_id.0)
        .unwrap_or(session_start);

    let sessions = make_authority_sessions(chaos_cfg.clients, session_zero);

    let authority_cfg = AuthorityConfig {
        start_tick: 0,
        grace_ticks: authority_grace,
        max_window: authority_max_window,
        max_credit: authority_max_credit,
        sessions,
        handshake: authority_handshake,
        state_hash_interval: 0,
    };

    println!(
        "[chaos] scenario: ticks={} clients={} loss={} jitter={}ms reorder={}%",
        chaos_cfg.ticks,
        chaos_cfg.clients,
        chaos_cfg.loss_percent,
        chaos_cfg.jitter_ms,
        chaos_cfg.reorder_percent
    );

    let metrics = chaos_metrics_path
        .map(|path| MetricsSink::create(path).context("failed to create chaos metrics sink"))
        .transpose()?;
    let pcap = chaos_pcap_path
        .map(|path| PcapRecorder::create(path).context("failed to initialise chaos PCAP recorder"))
        .transpose()?;
    let instrumentation = ChaosInstrumentation { metrics, pcap };

    let stats = chaos::run(chaos_cfg, connect_cfgs, authority_cfg, instrumentation)?;
    println!(
        "[chaos] final client progress {:?} | snapshots {:?}",
        stats.client_progress, stats.snapshots_applied
    );
    Ok(())
}

fn map_client_error(err: ClientTransportError, context: &str) -> anyhow::Error {
    anyhow!("client transport error during {context}: {err}")
}

fn map_server_error(err: ServerTransportError) -> anyhow::Error {
    anyhow!("server transport error: {err}")
}

struct InstrumentedClientChannel<C: ClientChannel> {
    inner: C,
    recorder: Option<PcapRecorder>,
    local_addr: SocketAddr,
    remote_addr: SocketAddr,
}

impl<C: ClientChannel> InstrumentedClientChannel<C> {
    fn new(
        inner: C,
        recorder: Option<PcapRecorder>,
        local_addr: SocketAddr,
        remote_addr: SocketAddr,
    ) -> Self {
        Self {
            inner,
            recorder,
            local_addr,
            remote_addr,
        }
    }
}

impl<C: ClientChannel> ClientChannel for InstrumentedClientChannel<C> {
    fn recv(&mut self) -> Result<Option<Packet>, ClientTransportError> {
        let packet = self.inner.recv()?;
        if let (Some(recorder), Some(ref pkt)) = (&self.recorder, &packet) {
            let bytes = pkt.encode().map_err(ClientTransportError::Encode)?;
            recorder
                .record_udp(self.remote_addr, self.local_addr, &bytes, SystemTime::now())
                .map_err(ClientTransportError::Io)?;
        }
        Ok(packet)
    }

    fn send(&mut self, packet: Packet) -> Result<(), ClientTransportError> {
        if let Some(recorder) = &self.recorder {
            let bytes = packet.encode().map_err(ClientTransportError::Encode)?;
            recorder
                .record_udp(self.local_addr, self.remote_addr, &bytes, SystemTime::now())
                .map_err(ClientTransportError::Io)?;
        }
        self.inner.send(packet)
    }
}

struct InstrumentedAuthorityChannel<C: AuthorityChannel> {
    inner: C,
    recorder: Option<PcapRecorder>,
    bind_addr: SocketAddr,
    peers: HashMap<u32, SocketAddr>,
}

impl<C: AuthorityChannel> InstrumentedAuthorityChannel<C> {
    fn new(
        inner: C,
        recorder: Option<PcapRecorder>,
        bind_addr: SocketAddr,
        peers: HashMap<u32, SocketAddr>,
    ) -> Self {
        Self {
            inner,
            recorder,
            bind_addr,
            peers,
        }
    }
}

impl<C: AuthorityChannel> AuthorityChannel for InstrumentedAuthorityChannel<C> {
    fn recv(&mut self) -> Result<Option<(u32, Packet)>, ServerTransportError> {
        let packet = self.inner.recv()?;
        if let (Some(recorder), Some((session_id, ref pkt))) = (&self.recorder, &packet) {
            if let Some(peer_addr) = self.peers.get(session_id) {
                let bytes = pkt.encode().map_err(ServerTransportError::Encode)?;
                recorder
                    .record_udp(*peer_addr, self.bind_addr, &bytes, SystemTime::now())
                    .map_err(ServerTransportError::Io)?;
            }
        }
        Ok(packet)
    }

    fn send(&mut self, session_id: u32, packet: Packet) -> Result<(), ServerTransportError> {
        if let Some(recorder) = &self.recorder {
            if let Some(peer_addr) = self.peers.get(&session_id) {
                let bytes = packet.encode().map_err(ServerTransportError::Encode)?;
                recorder
                    .record_udp(self.bind_addr, *peer_addr, &bytes, SystemTime::now())
                    .map_err(ServerTransportError::Io)?;
            }
        }
        self.inner.send(session_id, packet)
    }
}

fn default_tick_budget() -> u32 {
    env::var("FRONTIDE_NET_TICKS")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .and_then(|value| if value == 0 { None } else { Some(value) })
        .unwrap_or(200)
}

fn print_usage() {
    eprintln!(
        "Usage:\n  frontide-net-tools <command> [options]\n\nCommands:\n  client <session_id> <bind_addr> <remote_addr> [ticks|ticks=N] [metrics=<path>] [pcap=<path>]\n  server <bind_addr> <session@addr> [session@addr ...] [ticks|ticks=N] [hash=<interval>] [metrics=<path>] [pcap=<path>]\n  chaos [key=value ...]         In-process chaos harness\n\nEnvironment:\n  FRONTIDE_NET_TICKS  Override tick budget for client/server loops"
    );
}

fn print_chaos_usage() {
    eprintln!(
"Chaos usage:\n  frontide-net-tools chaos [key=value ...]\n\nParameters:\n  ticks=<u32>            Number of authority ticks (default 600)\n  clients=<usize>        Active player count (default 2)\n  joins=<a,b,...>       Activation tick per client (default 0 for all)\n  loss=<percent>        Drop probability (0-100 or 0.0-1.0)\n  jitter=<ms>           Max jitter per packet (default 0)\n  reorder=<percent>     Reorder probability (default 0)\n  reorder_window=<ms>   Extra delay window for reordered packets (default 0)\n  input_lead=<u32>      Minimum lead in ticks (default 2)\n  max_window=<u32>      Sliding window span (default 64)\n  max_credit=<u32>      Outstanding credit (default 32)\n  snapshot=<u16>        Snapshot interval in ticks (default 0)\n  grace=<u16>           Authority grace ticks (default 1)\n  session_start=<u32>   Base session id (default 1)\n  seed=<u64>            Chaos seed (decimal or 0x...)\n  metrics=<path>        Write scenario metrics to Prometheus text file\n  pcap=<path>           Capture synthetic packets to a PCAP file\n"
    );
}

fn parse_percent(value: &str) -> Result<u8> {
    let raw = value
        .parse::<f32>()
        .context("percent parameters require numeric values")?;
    let scaled = if raw <= 1.0 { raw * 100.0 } else { raw };
    if !(0.0..=100.0).contains(&scaled) {
        return Err(anyhow!("percent value must be between 0 and 100"));
    }
    Ok(scaled.round() as u8)
}

fn parse_seed(value: &str) -> Result<u64> {
    if let Some(hex) = value.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).context("invalid hexadecimal seed")
    } else {
        value.parse::<u64>().context("invalid seed value")
    }
}

fn parse_start_ticks(value: &str) -> Result<Vec<u32>> {
    value
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.trim().parse::<u32>().context("invalid join tick"))
        .collect()
}
