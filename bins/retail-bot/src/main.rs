// SPDX-License-Identifier: AGPL-3.0-or-later
//! `retail-bot`: the retail bot's tools. `census` checks the recorded client fields over retail
//! ledgers (which are session-bound, which hold an identity value). `windows` lists the windows
//! of a retail ledger the bot can play, `setup` the GM lines of a window's start. `run` logs in
//! to a server, plays one window there and judges the answers. `judge` compares the bot's own
//! states with those of a retail window, field by field.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use nw_capture::{
    CONNECTION_SEPARATOR, CaptureError, ConnectionId, ConnectionSpan, LedgerWriter,
    connection_messages, connections, is_retail_capture_path,
};
use nw_common::time::unix_ms;
use nw_dtls::{DtlsClientConfig, DtlsError};
use nw_rep_client::login::{
    CHARACTER_CREATION_PARAMS, WalkError, WalkSettings, host_overrides, login_token, walk,
};
use nw_rep_client::own_state::own_states;
use nw_rep_client::rep::{OwnLedger, RepClient, RepError};
use nw_rep_client::udp::{Hold, RunError, run_rep_with};
use retail_bot::census::Census;
use retail_bot::judge::{Side, Window, judge, weapon_difference};
use retail_bot::report::{Judged, SideSource, render, render_run};
use retail_bot::send::{Player, SETTLE_MS, Script, ScriptError};
use retail_bot::setup::{StartReader, damage_difference, damage_taken};
use retail_bot::window::candidates;

/// Between the ends of a window argument.
const WINDOW_SEPARATOR: &str = "..";
/// Environment variable with the bot account's password.
const PASSWORD_ENV: &str = "NW_SECRET_RETAIL_BOT_PASSWORD";
/// The DTLS record size: the `mtu` of `config/rep-gateway.toml`.
const DEFAULT_MTU: u32 = 1200;
/// How long the bot waits for its registration response (the test client's
/// `registration_timeout_seconds` in `config/client-bot.toml`).
const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(30);
/// Time for the login after the registration (the entry, the first state), on top of the
/// script's own time (my choice).
const LOGIN_ALLOWANCE: Duration = Duration::from_secs(60);
/// The bot's own ledger in the output directory.
const BOT_LEDGER_FILE: &str = "bot-ledger.bin";
/// The run report in the output directory.
const REPORT_FILE: &str = "report.tsv";

#[derive(Parser)]
#[command(
    name = "retail-bot",
    about = "Plays recorded retail client messages to the server and judges its answers."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Prints the census of the recorded client fields of retail ledgers.
    Census {
        /// Retail ledgers (`ledger.bin`).
        #[arg(required = true)]
        ledgers: Vec<PathBuf>,
    },
    /// Lists the candidate windows of a retail ledger and why the bot cannot play a window.
    Windows {
        /// The retail ledger.
        ledger: PathBuf,
    },
    /// Prints the GM lines of the character at the start of a retail window, and what they
    /// cannot match.
    Setup {
        /// The retail ledger.
        ledger: PathBuf,
        /// The retail connection, `context:number`.
        connection: ConnectionId,
        /// The window's start (Unix milliseconds).
        start_ms: u64,
        #[command(flatten)]
        slots: SlotsFrom,
    },
    /// Logs in to a server, plays one retail window there, and judges the server's answers.
    Run(Box<RunArgs>),
    /// Judges the bot's own states against those of a retail window.
    Judge {
        /// The retail ledger.
        retail_ledger: PathBuf,
        /// The retail connection, `context:number`.
        connection: ConnectionId,
        /// The retail window, `from_ms..to_ms` (Unix milliseconds, both included).
        #[arg(value_parser = parse_window)]
        window: Window,
        /// The bot's ledger.
        bot_ledger: PathBuf,
        /// The bot's connection, `context:number`; needed when its ledger holds more than one.
        #[arg(long)]
        bot_connection: Option<ConnectionId>,
        /// The bot's window, `from_ms..to_ms`; its whole connection when not given.
        #[arg(long, value_parser = parse_window)]
        bot_window: Option<Window>,
        /// Writes the report here instead of to the standard output.
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

/// The arguments of `run`.
#[derive(clap::Args)]
struct RunArgs {
    /// The retail ledger.
    retail_ledger: PathBuf,
    /// The retail connection, `context:number`.
    connection: ConnectionId,
    /// The retail window, `from_ms..to_ms` (Unix milliseconds, both included; see `windows`).
    #[arg(value_parser = parse_window)]
    window: Window,
    /// `https://login.<domain>`.
    #[arg(long)]
    login_url: String,
    /// `https://game.<domain>`.
    #[arg(long)]
    game_url: String,
    /// Sends the hosts of both URLs to this address instead of their DNS address.
    #[arg(long)]
    connect_address: Option<IpAddr>,
    /// The bot account (it needs GM rights for the setup lines).
    #[arg(long)]
    account: String,
    /// The account's password.
    #[arg(long, env = PASSWORD_ENV, hide_env_values = true)]
    password: String,
    /// The character.
    #[arg(long)]
    character: String,
    /// The REP gateway's certificate (PEM).
    #[arg(long)]
    certificate: PathBuf,
    /// The DTLS record size.
    #[arg(long, default_value_t = DEFAULT_MTU)]
    mtu: u32,
    /// The output directory: the bot's ledger and the report.
    #[arg(long)]
    out: PathBuf,
    #[command(flatten)]
    slots: SlotsFrom,
}

/// Another ledger of the same character, whose last whole slot lists and visible items stand in
/// for the ones the retail ledger did not send ([`StartReader::with_slots_of`]).
#[derive(clap::Args)]
struct SlotsFrom {
    /// The other ledger.
    #[arg(long)]
    slots_from: Option<PathBuf>,
    /// Its connection, `context:number`; needed when it holds more than one.
    #[arg(long, requires = "slots_from")]
    slots_connection: Option<ConnectionId>,
}

impl SlotsFrom {
    /// The other ledger's start at its end, when one is given.
    fn read(&self) -> Result<Option<StartReader>, BotError> {
        let Some(path) = &self.slots_from else {
            return Ok(None);
        };
        let ledger = read_retail(path)?;
        let span = pick(path, &ledger, self.slots_connection)?;
        let read =
            connection_messages(&ledger, span.id).map_err(|source| ledger_error(path, source))?;
        Ok(Some(StartReader::read(&read.messages, u64::MAX)))
    }
}

/// Why a tool run failed.
#[derive(Debug, thiserror::Error)]
enum BotError {
    /// A file cannot be read or written.
    #[error("{path}: {source}")]
    File {
        /// The file.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// A ledger does not read.
    #[error("{path}: {source}")]
    Ledger {
        /// The ledger.
        path: PathBuf,
        /// Cause.
        source: CaptureError,
    },
    /// A retail ledger path names a folder that holds no retail bytes.
    #[error("{0}: not a retail capture")]
    NotRetail(PathBuf),
    /// The ledger has no such connection, or more than one when none was named.
    #[error("{path}: choose a connection of: {connections}")]
    Connection {
        /// The ledger.
        path: PathBuf,
        /// Its connections.
        connections: String,
    },
    /// The window cannot be played.
    #[error(transparent)]
    Script(#[from] ScriptError),
    /// A host override does not read.
    #[error("host override: {0}")]
    Hosts(String),
    /// The HTTPS client cannot be built.
    #[error("HTTPS client: {0}")]
    Http(#[from] reqwest::Error),
    /// The gateway certificate does not read.
    #[error("certificate: {0}")]
    Dtls(#[from] DtlsError),
    /// The login failed.
    #[error(transparent)]
    Walk(#[from] WalkError),
    /// The client cannot start.
    #[error(transparent)]
    Rep(#[from] RepError),
    /// The connection failed; the report holds what the run did.
    #[error("the run stopped: {0}")]
    Run(#[from] RunError),
    /// The async runtime cannot start.
    #[error("runtime: {0}")]
    Runtime(std::io::Error),
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), BotError> {
    match cli.command {
        Command::Census { ledgers } => {
            let mut census = Census::default();
            for path in &ledgers {
                let ledger = read_retail(path)?;
                census
                    .add_ledger(&path.display().to_string(), &ledger)
                    .map_err(|source| ledger_error(path, source))?;
            }
            print!("{}", census.render());
            Ok(())
        }
        Command::Windows { ledger: path } => {
            let ledger = read_retail(&path)?;
            let name = path.display().to_string();
            let spans = connections(&ledger).map_err(|source| ledger_error(&path, source))?;
            let mut found = Vec::new();
            for span in spans {
                let read = connection_messages(&ledger, span.id)
                    .map_err(|source| ledger_error(&path, source))?;
                let states = own_states(&read.messages).states;
                found.extend(candidates(span.id, &read.messages, &states));
            }
            print!("{}", retail_bot::window::render(&name, &found));
            Ok(())
        }
        Command::Setup {
            ledger: path,
            connection,
            start_ms,
            slots,
        } => {
            let ledger = read_retail(&path)?;
            let span = pick(&path, &ledger, Some(connection))?;
            let read = connection_messages(&ledger, span.id)
                .map_err(|source| ledger_error(&path, source))?;
            print!(
                "{}",
                StartReader::read(&read.messages, start_ms)
                    .with_slots_of(slots.read()?.as_ref())
                    .setup()
                    .render()
            );
            Ok(())
        }
        Command::Run(args) => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(BotError::Runtime)?
            .block_on(play(*args)),
        Command::Judge {
            retail_ledger,
            connection,
            window,
            bot_ledger,
            bot_connection,
            bot_window,
            out,
        } => {
            let retail_bytes = read_retail(&retail_ledger)?;
            let retail_span = pick(&retail_ledger, &retail_bytes, Some(connection))?;
            let bot_bytes = read(&bot_ledger)?;
            let bot_span = pick(&bot_ledger, &bot_bytes, bot_connection)?;
            let bot_window = bot_window.unwrap_or(Window {
                from_ms: bot_span.first_ms,
                to_ms: bot_span.last_ms,
            });
            let retail = SideData::read(&retail_ledger, &retail_bytes, retail_span.id, window)?;
            let ours = SideData::read(&bot_ledger, &bot_bytes, bot_span.id, bot_window)?;
            let judgement = judge(retail.side(), ours.side());
            let differs = damage_difference(retail.damage, ours.damage)
                .into_iter()
                .chain(weapon_difference(retail.side(), ours.side()))
                .map(|line| format!("START DIFFERS\t{line}\tnot judged (design 2.4)\n"))
                .collect::<String>();
            let text = differs + &render(&retail.source, &ours.source, &judgement);
            match out {
                Some(path) => {
                    std::fs::write(&path, text).map_err(|source| BotError::File { path, source })
                }
                None => {
                    print!("{text}");
                    Ok(())
                }
            }
        }
    }
}

/// `run`: plays the window and writes the bot's ledger and the report into the output
/// directory.
async fn play(args: RunArgs) -> Result<(), BotError> {
    let retail_bytes = read_retail(&args.retail_ledger)?;
    let span = pick(&args.retail_ledger, &retail_bytes, Some(args.connection))?;
    let retail = connection_messages(&retail_bytes, span.id)
        .map_err(|source| ledger_error(&args.retail_ledger, source))?;
    let script = Script::of(
        &retail.messages,
        args.window,
        &own_states(&retail.messages).states,
        args.slots.read()?.as_ref(),
    )?;
    let hold = Hold::For(Duration::from_millis(script.play_ms()) + LOGIN_ALLOWANCE);
    std::fs::create_dir_all(&args.out).map_err(|source| BotError::File {
        path: args.out.clone(),
        source,
    })?;
    let bot_path = args.out.join(BOT_LEDGER_FILE);
    let file = std::fs::File::create(&bot_path).map_err(|source| BotError::File {
        path: bot_path.clone(),
        source,
    })?;
    let ledger: OwnLedger = LedgerWriter::new(Box::new(std::io::BufWriter::new(file)));
    // The HTTPS client takes the process's default provider; an error only says that one is
    // installed already.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let overrides = match args.connect_address {
        Some(address) => {
            host_overrides(&[&args.login_url, &args.game_url], address).map_err(BotError::Hosts)?
        }
        None => Vec::new(),
    };
    let http = overrides
        .into_iter()
        .fold(reqwest::Client::builder(), |builder, (host, address)| {
            builder.resolve(&host, address)
        })
        .build()?;
    let trusted = DtlsClientConfig::new(&read(&args.certificate)?)?;
    let settings = WalkSettings {
        login_url: args.login_url,
        game_url: args.game_url,
        account: args.account,
        password: args.password,
        character_name: args.character,
        creation_params: CHARACTER_CREATION_PARAMS.to_owned(),
    };
    let admission = walk(&http, &settings, |line| println!("{line}")).await?;
    let client =
        RepClient::new(&trusted, args.mtu, login_token(&admission.token), 0)?.with_ledger(ledger);
    let mut player = Player::new(script);
    let ran = run_rep_with(
        admission.rep_address,
        client,
        hold,
        REGISTRATION_TIMEOUT,
        |client, outcome, _| player.tick(client, std::mem::take(&mut outcome.messages), unix_ms()),
    )
    .await;
    let windows = player
        .notes()
        .zero_ms
        .map(|zero_ms| player.script().judged_windows(zero_ms));
    let finished = player.finished();
    let phase = player.phase_name();
    let mut notes = player.into_notes();
    if !finished {
        notes
            .notes
            .push(format!("the run ended in the {phase} phase"));
    }
    if let Err(error) = &ran {
        notes.notes.push(format!("the run stopped: {error}"));
    }
    let text = match windows {
        Some((retail_window, bot_window)) => {
            let bot_bytes = read(&bot_path)?;
            let bot_span = pick(&bot_path, &bot_bytes, None)?;
            let retail =
                SideData::read(&args.retail_ledger, &retail_bytes, span.id, retail_window)?;
            let ours = SideData::read(&bot_path, &bot_bytes, bot_span.id, bot_window)?;
            notes
                .start_differs
                .extend(damage_difference(retail.damage, ours.damage));
            notes
                .start_differs
                .extend(weapon_difference(retail.side(), ours.side()));
            let judgement = judge(retail.side(), ours.side());
            render_run(
                &notes,
                Some(Judged {
                    retail: &retail.source,
                    ours: &ours.source,
                    judgement: &judgement,
                }),
            )
        }
        None => render_run(&notes, None),
    };
    let report = args.out.join(REPORT_FILE);
    std::fs::write(&report, text).map_err(|source| BotError::File {
        path: report.clone(),
        source,
    })?;
    println!("report: {}", report.display());
    ran?;
    Ok(())
}

/// One side of a judge run: its own states and where they came from.
struct SideData {
    states: Vec<nw_rep_client::own_state::OwnState>,
    source: SideSource,
    /// The damage messages from the settle to the window end ([`damage_taken`]).
    damage: usize,
}

impl SideData {
    fn read(
        path: &Path,
        ledger: &[u8],
        id: ConnectionId,
        window: Window,
    ) -> Result<Self, BotError> {
        let read = connection_messages(ledger, id).map_err(|source| ledger_error(path, source))?;
        let own = own_states(&read.messages);
        let damage = damage_taken(
            &read.messages,
            window.from_ms.saturating_sub(SETTLE_MS),
            window.to_ms,
        );
        Ok(Self {
            damage,
            states: own.states,
            source: SideSource {
                ledger: path.display().to_string(),
                connection: id,
                window,
                zero_ms: window.from_ms,
                unread: own.unread,
                failures: read.failures,
            },
        })
    }

    fn side(&self) -> Side<'_> {
        Side {
            states: &self.states,
            window: self.source.window,
            zero_ms: self.source.zero_ms,
        }
    }
}

/// The connection `wanted` of a ledger, or its only connection when none is named.
fn pick(
    path: &Path,
    ledger: &[u8],
    wanted: Option<ConnectionId>,
) -> Result<ConnectionSpan, BotError> {
    let spans = connections(ledger).map_err(|source| ledger_error(path, source))?;
    let found = match wanted {
        Some(id) => spans.iter().find(|span| span.id == id).copied(),
        None if spans.len() == 1 => spans.first().copied(),
        None => None,
    };
    found.ok_or_else(|| BotError::Connection {
        path: path.to_path_buf(),
        connections: spans
            .iter()
            .map(|span| {
                format!(
                    "{}{CONNECTION_SEPARATOR}{} ({}..{} ms, {} records)",
                    span.id.context, span.id.number, span.first_ms, span.last_ms, span.records
                )
            })
            .collect::<Vec<_>>()
            .join(", "),
    })
}

/// The bytes of a retail ledger; a path in a folder of non-retail bytes is refused.
fn read_retail(path: &Path) -> Result<Vec<u8>, BotError> {
    if !is_retail_capture_path(path) {
        return Err(BotError::NotRetail(path.to_path_buf()));
    }
    read(path)
}

fn read(path: &Path) -> Result<Vec<u8>, BotError> {
    std::fs::read(path).map_err(|source| BotError::File {
        path: path.to_path_buf(),
        source,
    })
}

fn ledger_error(path: &Path, source: CaptureError) -> BotError {
    BotError::Ledger {
        path: path.to_path_buf(),
        source,
    }
}

/// `from_ms..to_ms`.
fn parse_window(text: &str) -> Result<Window, String> {
    let (from, to) = text
        .split_once(WINDOW_SEPARATOR)
        .ok_or_else(|| format!("{text}: expected from_ms{WINDOW_SEPARATOR}to_ms"))?;
    let window = Window {
        from_ms: from.parse().map_err(|error| format!("{from}: {error}"))?,
        to_ms: to.parse().map_err(|error| format!("{to}: {error}"))?,
    };
    if window.from_ms > window.to_ms {
        return Err(format!("{text}: the window ends before it starts"));
    }
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_parses() {
        assert_eq!(
            parse_window("10..20"),
            Ok(Window {
                from_ms: 10,
                to_ms: 20
            })
        );
        assert!(parse_window("20..10").is_err());
    }

    #[test]
    fn a_path_of_non_retail_bytes_is_refused() {
        let path = Path::new("local-data/captures/Not Retail Captures/a/ledger.bin");
        assert!(matches!(read_retail(path), Err(BotError::NotRetail(_))));
        let trace = Path::new("local-data/logs/client-trace/ledger.bin");
        assert!(matches!(read_retail(trace), Err(BotError::NotRetail(_))));
    }
}
