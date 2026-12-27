// SPDX-License-Identifier: AGPL-3.0-or-later
//! Runs a [`RepClient`] over a UDP socket: registration, then a hold with ping echo, then close.
//!
//! A bad connection for a test (the anti-cheat notes: "lag must not flag honest players"): with
//! [`LINK_FAULTS_ENV`] set to `<lag ms>,<jitter ms>,<loss percent>` every datagram in both
//! directions waits the lag plus a random part of the jitter, in its order, and the loss share
//! of them is dropped ([`LinkFaults`]).

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::net::UdpSocket;

use crate::rep::{Received, RepClient, RepError, RepEvent};

/// Time between polls of the client.
pub const TICK: Duration = Duration::from_millis(10);
/// Largest UDP datagram read.
pub const MAX_UDP_DATAGRAM: usize = 64 * 1024;
/// The most datagrams one pass of the loop reads: every datagram that came, up to a bound that
/// keeps the bot's ticks going under a flood.
const MAX_DATAGRAMS_PER_PASS: usize = 512;
/// Server pings per second of hold: about one (spec section 15 item 4).
pub const EXPECTED_PINGS_PER_SECOND: f64 = 1.0;
/// Share of the expected pings that must arrive, so a delay or a loss does not fail the run.
pub const MIN_PING_SHARE: f64 = 0.5;
/// Any local address and port.
pub const ANY_LOCAL: &str = "0.0.0.0:0";
/// How long the server may send nothing after the registration before the bot takes its
/// connection as lost: the gateway's own limit for a silent client (`silence_timeout_ms` of
/// `config/rep-gateway.toml`), which pings each client every second (`ping_interval_ms`). A
/// connection the gateway dropped sends nothing more, and a bot that sent only unreliable frames
/// never noticed (run 13 2026-11-30: two arena bots dropped at 11:03:23 and 11:03:26 reported
/// themselves still in the match when their hold ended, 17 minutes later).
pub const SERVER_SILENCE_LIMIT: Duration = Duration::from_secs(10);
/// The environment variable of a bad connection: `<lag ms>,<jitter ms>,<loss percent>`.
pub const LINK_FAULTS_ENV: &str = "NW_BOT_LINK_FAULTS";
/// The separator of [`LINK_FAULTS_ENV`]'s three numbers.
const LINK_FAULTS_SEPARATOR: char = ',';
/// A hundred percent.
const ALL_PERCENT: u64 = 100;

/// The faults of a bad connection ([`LINK_FAULTS_ENV`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkFaults {
    /// The wait of each datagram.
    pub lag: Duration,
    /// The most a datagram waits on top of the lag (a random part of it).
    pub jitter: Duration,
    /// The share of datagrams dropped, percent.
    pub loss_percent: u64,
}

impl LinkFaults {
    /// The faults of text `text` (`150,80,3`); `None` when it is not three numbers.
    pub fn parse(text: &str) -> Option<Self> {
        let mut numbers = text
            .split(LINK_FAULTS_SEPARATOR)
            .map(|part| part.trim().parse::<u64>().ok());
        let (Some(Some(lag)), Some(Some(jitter)), Some(Some(loss)), None) = (
            numbers.next(),
            numbers.next(),
            numbers.next(),
            numbers.next(),
        ) else {
            return None;
        };
        (loss <= ALL_PERCENT).then_some(Self {
            lag: Duration::from_millis(lag),
            jitter: Duration::from_millis(jitter),
            loss_percent: loss,
        })
    }

    /// The faults of [`LINK_FAULTS_ENV`]: none when it is not set or does not read.
    fn from_env() -> Self {
        std::env::var(LINK_FAULTS_ENV)
            .ok()
            .and_then(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    const fn is_clean(self) -> bool {
        self.lag.is_zero() && self.jitter.is_zero() && self.loss_percent == 0
    }
}

/// One direction of a bad connection: the datagrams that wait, in order, each with the time it
/// goes on.
#[derive(Debug)]
struct FaultyPipe {
    faults: LinkFaults,
    waiting: VecDeque<(Instant, Vec<u8>)>,
    /// The state of its random numbers (xorshift).
    random: u64,
}

impl FaultyPipe {
    fn new(faults: LinkFaults, seed: u64) -> Self {
        Self {
            faults,
            waiting: VecDeque::new(),
            random: seed | 1,
        }
    }

    fn next_random(&mut self) -> u64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        self.random
    }

    /// Takes `datagram` at `now`: dropped at the loss share, else it waits its lag and jitter,
    /// after the datagram before it.
    fn push(&mut self, now: Instant, datagram: Vec<u8>) {
        if self.next_random() % ALL_PERCENT < self.faults.loss_percent {
            return;
        }
        let jitter_ms = u64::try_from(self.faults.jitter.as_millis()).unwrap_or(u64::MAX);
        let extra = Duration::from_millis(self.next_random() % jitter_ms.saturating_add(1));
        let due = now + self.faults.lag + extra;
        let due = self
            .waiting
            .back()
            .map_or(due, |(before, _)| due.max(*before));
        self.waiting.push_back((due, datagram));
    }

    /// The datagrams whose time came by `now`, in order.
    fn due(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while self.waiting.front().is_some_and(|(due, _)| *due <= now) {
            if let Some((_, datagram)) = self.waiting.pop_front() {
                out.push(datagram);
            }
        }
        out
    }
}

/// How long a client stays after its registration response.
#[derive(Debug, Clone)]
pub enum Hold {
    /// This long after the response.
    For(Duration),
    /// Until the value turns `true` (also before the response).
    UntilStopped(tokio::sync::watch::Receiver<bool>),
    /// This long after the response, or until the value turns `true`: what comes first.
    AtMost(Duration, tokio::sync::watch::Receiver<bool>),
}

impl Hold {
    /// Whether the hold is over, `held` after the response (`None` before it).
    pub fn is_over(&self, held: Option<Duration>) -> bool {
        match self {
            Self::For(hold) => held.is_some_and(|held| held >= *hold),
            Self::UntilStopped(stop) => *stop.borrow(),
            Self::AtMost(hold, stop) => *stop.borrow() || held.is_some_and(|held| held >= *hold),
        }
    }
}

/// What happened on the connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepOutcome {
    /// Registration status, when a response arrived.
    pub status: Option<u32>,
    /// Server version text of the response.
    pub server_version: Option<String>,
    /// Pings echoed during the hold.
    pub pings: u32,
    /// Time from the registration response to the end of the run.
    pub held: Duration,
    /// Whether the server closed the connection.
    pub closed_by_server: bool,
    /// The other server messages, in order.
    pub messages: Vec<Received>,
}

impl RepOutcome {
    /// Whether at least [`MIN_PING_SHARE`] of the expected pings arrived during the hold, and at
    /// least one.
    pub fn pings_kept_up(&self) -> bool {
        let expected = self.held.as_secs_f64() * EXPECTED_PINGS_PER_SECOND;
        self.pings > 0 && f64::from(self.pings) >= expected * MIN_PING_SHARE
    }
}

/// The failure of a per-tick hook, boxed into [`RunError::Tick`].
pub type TickFailure = Box<dyn std::error::Error + Send + Sync>;

/// A failed REP run.
#[derive(Debug, Error)]
pub enum RunError {
    /// The UDP socket failed.
    #[error("UDP socket failed: {0}")]
    Socket(#[from] std::io::Error),
    /// The protocol failed.
    #[error(transparent)]
    Rep(#[from] RepError),
    /// The server sent nothing for [`SERVER_SILENCE_LIMIT`] after the registration.
    #[error("the server sent nothing for {} s", SERVER_SILENCE_LIMIT.as_secs())]
    ServerSilent,
    /// The caller's per-tick hook failed ([`run_rep_with`]); the hook's crate owns the error.
    #[error(transparent)]
    Tick(TickFailure),
}

/// When the server last sent a datagram ([`SERVER_SILENCE_LIMIT`]).
#[derive(Debug, Clone, Copy)]
struct ServerHeard {
    last: Instant,
}

impl ServerHeard {
    /// Datagrams `arrived` at `now`: any of them is a word from the server.
    fn note(&mut self, arrived: usize, now: Instant) {
        if arrived > 0 {
            self.last = now;
        }
    }

    /// Whether the server sent nothing for [`SERVER_SILENCE_LIMIT`] by `now`.
    fn is_silent(self, now: Instant) -> bool {
        now.saturating_duration_since(self.last) >= SERVER_SILENCE_LIMIT
    }
}

/// Runs `client` against `gateway` until the server closes, `timeout` passes without a
/// registration response, or the `hold` is over. Then it closes the connection.
///
/// # Errors
///
/// Returns [`RunError`] when the socket or a protocol layer fails, or when the server sent
/// nothing for [`SERVER_SILENCE_LIMIT`] after the registration.
pub async fn run_rep(
    gateway: SocketAddr,
    client: RepClient,
    hold: Hold,
    timeout: Duration,
) -> Result<RepOutcome, RunError> {
    run_rep_with(gateway, client, hold, timeout, |_, _, _| {
        Ok::<(), std::convert::Infallible>(())
    })
    .await
}

/// [`run_rep`], and after the registration response `on_tick` runs about every [`TICK`] with the
/// client, the outcome so far, and the time since the response; it may queue client messages and
/// take the messages it has read out of the outcome. Its error, of any type of the caller, ends
/// the run as [`RunError::Tick`].
///
/// # Errors
///
/// Returns [`RunError`] when the socket, a protocol layer, or `on_tick` fails, or when the
/// server went silent ([`SERVER_SILENCE_LIMIT`]).
pub async fn run_rep_with<E: Into<TickFailure>>(
    gateway: SocketAddr,
    client: RepClient,
    hold: Hold,
    timeout: Duration,
    on_tick: impl FnMut(&mut RepClient, &mut RepOutcome, Duration) -> Result<(), E>,
) -> Result<RepOutcome, RunError> {
    let socket = UdpSocket::bind(ANY_LOCAL).await?;
    run_rep_on(socket, gateway, client, hold, timeout, on_tick).await
}

/// [`run_rep_with`] on `socket`.
///
/// # Errors
///
/// Returns [`RunError`] when the socket, a protocol layer, or `on_tick` fails, or when the
/// server went silent ([`SERVER_SILENCE_LIMIT`]).
pub async fn run_rep_on<E: Into<TickFailure>>(
    socket: UdpSocket,
    gateway: SocketAddr,
    mut client: RepClient,
    hold: Hold,
    timeout: Duration,
    mut on_tick: impl FnMut(&mut RepClient, &mut RepOutcome, Duration) -> Result<(), E>,
) -> Result<RepOutcome, RunError> {
    let started = Instant::now();
    let now = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut outcome = RepOutcome::default();
    let mut registered_at: Option<Instant> = None;
    let mut buffer = vec![0_u8; MAX_UDP_DATAGRAM];
    let faults = LinkFaults::from_env();
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
        })
        ^ u64::from(std::process::id());
    let mut outgoing = FaultyPipe::new(faults, seed);
    let mut incoming = FaultyPipe::new(faults, seed.rotate_left(32));
    let mut heard = ServerHeard {
        last: Instant::now(),
    };
    loop {
        let held = hold.is_over(registered_at.map(|at| at.elapsed()));
        let waited = registered_at.is_none() && started.elapsed() >= timeout;
        // A client that closed itself (`on_tick`, its work done) ends the run.
        if outcome.closed_by_server || held || waited || client.is_closed() {
            break;
        }
        if let Some(at) = registered_at {
            on_tick(&mut client, &mut outcome, at.elapsed())
                .map_err(|error| RunError::Tick(error.into()))?;
        }
        for datagram in client.poll(now())? {
            if faults.is_clean() {
                socket.send_to(&datagram, gateway).await?;
            } else {
                outgoing.push(Instant::now(), datagram);
            }
        }
        for datagram in outgoing.due(Instant::now()) {
            socket.send_to(&datagram, gateway).await?;
        }
        let mut arrived = incoming.due(Instant::now());
        for datagram in read_ready(&socket, &mut buffer).await? {
            if faults.is_clean() {
                arrived.push(datagram);
            } else {
                incoming.push(Instant::now(), datagram);
            }
        }
        // Checked after the read: a bot whose own loop stood takes the datagrams that came
        // meanwhile first.
        heard.note(arrived.len(), Instant::now());
        if registered_at.is_some() && heard.is_silent(Instant::now()) {
            return Err(RunError::ServerSilent);
        }
        for datagram in arrived {
            receive(
                &mut client,
                &mut outcome,
                &mut registered_at,
                now(),
                &datagram,
            )?;
        }
    }
    outcome.held = registered_at.map_or(Duration::ZERO, |at| at.elapsed());
    if !outcome.closed_by_server {
        client.close()?;
        for datagram in client.poll(now())? {
            socket.send_to(&datagram, gateway).await?;
        }
    }
    Ok(outcome)
}

/// The datagrams that came on `socket`: it waits up to [`TICK`] for the first, then takes each one
/// already there, at most [`MAX_DATAGRAMS_PER_PASS`]. One datagram a pass let the server's
/// datagrams pile up behind a slow tick, and its acks came too late (runs8 2026-11-29: two bots
/// ended with "reliable frame sent 10 times without an ack" after a stuck walk).
async fn read_ready(socket: &UdpSocket, buffer: &mut [u8]) -> std::io::Result<Vec<Vec<u8>>> {
    let Ok(first) = tokio::time::timeout(TICK, socket.recv_from(buffer)).await else {
        return Ok(Vec::new());
    };
    let (len, _) = first?;
    let mut datagrams = vec![buffer[..len].to_vec()];
    while datagrams.len() < MAX_DATAGRAMS_PER_PASS {
        match socket.try_recv_from(buffer) {
            Ok((len, _)) => datagrams.push(buffer[..len].to_vec()),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error),
        }
    }
    Ok(datagrams)
}

/// `client` reads `datagram` at `now_ms`; its events go into `outcome`.
fn receive(
    client: &mut RepClient,
    outcome: &mut RepOutcome,
    registered_at: &mut Option<Instant>,
    now_ms: u64,
    datagram: &[u8],
) -> Result<(), RunError> {
    for event in client.receive(now_ms, datagram)? {
        match event {
            RepEvent::Connected => {}
            RepEvent::Registered(response) => {
                outcome.status = Some(response.uint32_at_0x8);
                outcome.server_version =
                    Some(String::from_utf8_lossy(&response.bytes_at_0x38).into_owned());
                *registered_at = Some(Instant::now());
            }
            RepEvent::Pinged => outcome.pings += 1,
            RepEvent::Closed { .. } => outcome.closed_by_server = true,
            RepEvent::Message(received) => outcome.messages.push(received),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: u64 = 0x5eed;
    const DATAGRAMS: usize = 1_000;

    #[tokio::test]
    async fn one_pass_reads_every_datagram_that_came() {
        const SENT: u8 = 20;
        let reader = UdpSocket::bind("127.0.0.1:0").await.expect("reader");
        let writer = UdpSocket::bind("127.0.0.1:0").await.expect("writer");
        let to = reader.local_addr().expect("address");
        for index in 0..SENT {
            writer.send_to(&[index], to).await.expect("send");
        }
        // The datagrams reach the reader's socket before the pass.
        tokio::time::sleep(TICK).await;
        let mut buffer = vec![0_u8; MAX_UDP_DATAGRAM];
        let read = read_ready(&reader, &mut buffer).await.expect("read");
        let expected: Vec<Vec<u8>> = (0..SENT).map(|index| vec![index]).collect();
        assert_eq!(read, expected);
        assert!(
            read_ready(&reader, &mut buffer)
                .await
                .expect("read")
                .is_empty()
        );
    }

    /// A datagram is a word from the server; with none for [`SERVER_SILENCE_LIMIT`] the server is
    /// silent.
    #[test]
    fn a_server_with_no_datagram_for_the_limit_is_silent() {
        const ONE_MS: Duration = Duration::from_millis(1);
        let start = Instant::now();
        let mut heard = ServerHeard { last: start };
        assert!(!heard.is_silent(start + SERVER_SILENCE_LIMIT - ONE_MS));
        assert!(heard.is_silent(start + SERVER_SILENCE_LIMIT));
        heard.note(0, start + SERVER_SILENCE_LIMIT);
        assert!(heard.is_silent(start + SERVER_SILENCE_LIMIT), "no datagram");
        heard.note(1, start + SERVER_SILENCE_LIMIT);
        assert!(!heard.is_silent(start + SERVER_SILENCE_LIMIT + ONE_MS));
    }

    #[test]
    fn link_faults_read_lag_jitter_and_loss() {
        assert_eq!(
            LinkFaults::parse("150, 80,3"),
            Some(LinkFaults {
                lag: Duration::from_millis(150),
                jitter: Duration::from_millis(80),
                loss_percent: 3,
            })
        );
        assert_eq!(LinkFaults::parse("150,80"), None);
        assert_eq!(LinkFaults::parse("150,80,3,1"), None);
        assert_eq!(LinkFaults::parse("150,80,101"), None);
        assert!(LinkFaults::default().is_clean());
    }

    /// A bad link holds each datagram its lag and keeps the order; a lossless one drops none,
    /// a 10 % one drops about a tenth.
    #[test]
    fn a_bad_link_delays_in_order_and_drops_its_share() {
        let faults = LinkFaults {
            lag: Duration::from_millis(100),
            jitter: Duration::from_millis(50),
            loss_percent: 0,
        };
        let start = Instant::now();
        let mut pipe = FaultyPipe::new(faults, SEED);
        for index in 0..DATAGRAMS {
            pipe.push(start, index.to_be_bytes().to_vec());
        }
        assert!(pipe.due(start + Duration::from_millis(99)).is_empty());
        let all = pipe.due(start + Duration::from_millis(151));
        assert_eq!(all.len(), DATAGRAMS);
        assert!(
            all.windows(2).all(|pair| pair[0] < pair[1]),
            "the order holds"
        );
        let mut lossy = FaultyPipe::new(
            LinkFaults {
                loss_percent: 10,
                ..faults
            },
            SEED,
        );
        for index in 0..DATAGRAMS {
            lossy.push(start, index.to_be_bytes().to_vec());
        }
        let kept = lossy.due(start + Duration::from_secs(1)).len();
        assert!((850..=950).contains(&kept), "kept {kept}");
    }

    const HOLD: Duration = Duration::from_secs(60);
    const FULL_PINGS: u32 = 60;
    const EARLY_STOP_PINGS: u32 = 3;

    #[test]
    fn a_held_client_stops_when_told() {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let hold = Hold::UntilStopped(stopped);
        assert!(!hold.is_over(Some(HOLD * 10)), "no time limit");
        assert!(!hold.is_over(None));
        stop.send(true).expect("send");
        assert!(hold.is_over(Some(Duration::ZERO)));
        assert!(hold.is_over(None), "also before the registration");
    }

    #[test]
    fn a_timed_client_stops_at_its_time_or_when_told() {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let hold = Hold::AtMost(HOLD, stopped);
        assert!(!hold.is_over(None), "the registration timeout decides then");
        assert!(!hold.is_over(Some(HOLD - Duration::from_millis(1))));
        assert!(hold.is_over(Some(HOLD)));
        stop.send(true).expect("send");
        assert!(hold.is_over(Some(Duration::ZERO)));
        assert!(hold.is_over(None), "also before the registration");
    }

    #[test]
    fn a_timed_hold_is_unchanged() {
        let hold = Hold::For(HOLD);
        assert!(!hold.is_over(None), "the registration timeout decides then");
        assert!(!hold.is_over(Some(HOLD - Duration::from_millis(1))));
        assert!(hold.is_over(Some(HOLD)));
    }

    #[test]
    fn pings_must_last_the_whole_hold() {
        let outcome = |pings| RepOutcome {
            pings,
            held: HOLD,
            ..RepOutcome::default()
        };
        assert!(outcome(FULL_PINGS).pings_kept_up());
        assert!(!outcome(EARLY_STOP_PINGS).pings_kept_up());
        assert!(!outcome(0).pings_kept_up());
    }
}
