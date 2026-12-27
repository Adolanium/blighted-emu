// SPDX-License-Identifier: AGPL-3.0-or-later
//! `client-bot`: the light client bot.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use client_bot::answers::{differences, server_answers};
use client_bot::boards::read_board;
use client_bot::bot::{BotReport, Kit, Outings};
use client_bot::brain::ACTIVITIES;
use client_bot::config::{BotConfig, DEFAULT_CONFIG, PASSWORD_ENV, load_bot_config};
use client_bot::fleet::{
    Check, FleetRun, FleetSettings, MAX_BOTS, NewClient, ProcessUse, error_kinds, run_fleet,
};
use client_bot::recipe::{
    NOT_FROM_RETAIL, Played, RECIPES_DIR, Recipe, RecipeStatus, check_against_capture, draft,
    find_played, read_recipes, retail_stretch,
};
use client_bot::sends::PreparedSends;
use nw_capture::{ConnectionId, connections, is_retail_capture_path};
use nw_dtls::DtlsClientConfig;
use nw_rep_client::creation::bot_creation_params;
use nw_rep_client::login::host_overrides;
use nw_rep_client::rep::RepClient;

const SECONDS_PER_MINUTE: u64 = 60;
/// The captures folder when `NW_CAPTURES_DIR` is not set.
const DEFAULT_CAPTURES_DIR: &str = "local-data/captures";
/// The environment variable of the captures folder.
const CAPTURES_DIR_ENV: &str = "NW_CAPTURES_DIR";

#[derive(Parser)]
#[command(name = "client-bot", about = "The light client bot.")]
struct Cli {
    /// Configuration file. The bot password comes from `NW_SECRET_BOT_SWARM_PASSWORD`.
    #[arg(long, default_value = DEFAULT_CONFIG)]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Prints the client frames of a retail connection: the keys of each frame by the client's
    /// key sets, the inputs those keys do not explain, and the other client messages.
    Scan {
        /// The retail ledger.
        ledger: PathBuf,
        /// The connection, `context:number`; every connection when not given.
        connection: Option<ConnectionId>,
        /// The first Unix ms to print.
        #[arg(long, default_value_t = 0)]
        from_ms: u64,
        /// The last Unix ms to print.
        #[arg(long, default_value_t = u64::MAX)]
        to_ms: u64,
    },
    /// The action recipes.
    #[command(subcommand)]
    Recipes(RecipesCommand),
    /// Runs `[fleet]`: many bots in this process, each plays the course and then walks to
    /// `walk_to` or goes after its `goals`. With `duration_seconds = 0` it runs until the
    /// standard input closes.
    Fleet {
        /// Bots to run in place of `[fleet] bots`.
        #[arg(long)]
        bots: Option<usize>,
    },
    /// Prints each activity of plan step 5 with what it still lacks.
    Activities {
        /// The recipes folder.
        #[arg(long, default_value = RECIPES_DIR)]
        dir: PathBuf,
    },
}

#[derive(Subcommand)]
enum RecipesCommand {
    /// Prints the draft recipe of a retail stretch (TOML), to be checked and saved by hand.
    Draft {
        /// The recipe's name.
        name: String,
        /// The player action.
        action: String,
        /// The retail ledger, a path under the captures folder.
        ledger: String,
        /// The connection, `context:number`.
        connection: ConnectionId,
        /// The first Unix ms of the stretch.
        from_ms: u64,
        /// The last Unix ms of the stretch.
        to_ms: u64,
        /// The client's input list (`{"inputs": [name, ...]}`, the input names by number), to
        /// name the recorded inputs in the proof's note.
        #[arg(long)]
        inputs: Option<PathBuf>,
    },
    /// The gate of every recipe: each built recipe against its retail stretch.
    Check {
        /// The recipes folder.
        #[arg(long, default_value = RECIPES_DIR)]
        dir: PathBuf,
    },
    /// The live gate of a fleet run (plan steps 3 and 4): finds the course, in order, in each
    /// recorded bot connection (the gateway's client ledgers, `client_ledger_dir`).
    Played {
        /// The recipes folder.
        #[arg(long, default_value = RECIPES_DIR)]
        dir: PathBuf,
        /// The recipes each bot played, in order, comma separated (`[fleet] course`).
        #[arg(long, value_delimiter = ',', required = true)]
        course: Vec<String>,
        /// The course of the second bot of each pair (`[fleet] partner_course`); a connection
        /// passes with either course.
        #[arg(long, value_delimiter = ',')]
        partner_course: Vec<String>,
        /// Also hold the server's answers to each recipe against the answers of its retail
        /// stretch, in kind (`client_bot::answers`; the retail captures of `NW_CAPTURES_DIR`).
        #[arg(long)]
        answers: bool,
        /// The recorded ledgers.
        #[arg(required = true)]
        ledgers: Vec<PathBuf>,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("client-bot: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Scan {
            ledger,
            connection,
            from_ms,
            to_ms,
        } => scan(&ledger, connection, from_ms, to_ms),
        Command::Recipes(RecipesCommand::Draft {
            name,
            action,
            ledger,
            connection,
            from_ms,
            to_ms,
            inputs,
        }) => {
            let bytes = read_retail(&captures_dir().join(&ledger))?;
            let (reads, sends) = retail_stretch(&bytes, connection, from_ms, to_ms)?;
            let names = inputs.as_deref().map(read_input_names).transpose()?;
            let named = |inputs: BTreeSet<u32>| {
                inputs
                    .iter()
                    .map(|&input| {
                        let name = names
                            .as_ref()
                            .and_then(|names| names.get(input as usize))
                            .map_or("unnamed", String::as_str);
                        format!("{input} {name}")
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let recorded = named(reads.iter().flat_map(|read| read.extra.clone()).collect());
            let left_out = named(reads.iter().flat_map(|read| read.missing.clone()).collect());
            let note = [("recorded inputs", recorded), ("left-out inputs", left_out)]
                .into_iter()
                .filter(|(_, inputs)| !inputs.is_empty())
                .map(|(what, inputs)| format!("{what}: {inputs}"))
                .collect::<Vec<_>>()
                .join("; ");
            let recipe = Recipe {
                name,
                action,
                status: RecipeStatus::Built,
                unknown: None,
                pad: reads
                    .first()
                    .is_some_and(|read| read.controls.device == nw_messages::InputDevice::Pad),
                held: Vec::new(),
                proof: client_bot::recipe::Proof {
                    ledger,
                    connection: format!("{}:{}", connection.context, connection.number),
                    from_ms,
                    to_ms,
                    functions: Vec::new(),
                    note,
                },
                steps: draft(&reads, &sends),
            };
            print!("{}", recipe.to_toml().map_err(|error| error.to_string())?);
            Ok(())
        }
        Command::Recipes(RecipesCommand::Check { dir }) => check(&dir),
        Command::Recipes(RecipesCommand::Played {
            dir,
            course,
            partner_course,
            answers,
            ledgers,
        }) => played(&dir, &course, &partner_course, answers, &ledgers),
        Command::Fleet { bots } => fleet(&cli.config, bots),
        Command::Activities { dir } => {
            let recipes = read_recipes(&dir).map_err(|error| error.to_string())?;
            for activity in ACTIVITIES {
                println!("{}", activity.readiness(&recipes).line());
            }
            Ok(())
        }
    }
}

/// Runs the fleet of the configuration `config_path`.
fn fleet(config_path: &Path, bots: Option<usize>) -> Result<(), String> {
    let config = load_bot_config(config_path).map_err(|error| error.to_string())?;
    let password = std::env::var(PASSWORD_ENV).map_err(|_| format!("{PASSWORD_ENV} is not set"))?;
    let settings = Arc::new(fleet_settings(&config, bots, password)?);
    let then = config.fleet.then()?;
    let kit = Kit::load(
        &config.recipes_dir,
        &config.captures_dir,
        config.fleet.course.clone(),
        config.fleet.partner_course.clone(),
        then,
    )?;
    let kit = kit
        .with_group_size(config.fleet.group_size)
        .with_tutorial_skip(config.fleet.skip_tutorial)
        .with_tour(config.fleet.tour)
        .with_dungeon_vote(config.fleet.dungeon_vote)
        .with_duet(config.fleet.together)?
        .with_games(
            config.fleet.match_kinds()?,
            config.fleet.visits.clone(),
            Outings {
                world_events: config.fleet.world_events,
                elite_chests: config.fleet.elite_chests,
            },
            config.fleet.war,
        );
    let kit = match config.fleet.dungeon_run()? {
        Some((game_mode, scripts, walk)) => kit.with_dungeon(
            game_mode,
            scripts,
            &config.captures_dir.join(walk),
            config.fleet.dungeon_runs,
            config.fleet.dungeon_difficulty,
        )?,
        None => kit,
    };
    let kit = match config.fleet.quest_pick()? {
        Some((guide, pick)) => kit.with_quests(guide, &pick)?,
        None => kit,
    };
    let kit = match &config.fleet.hit_volumes_file {
        Some(path) => kit.with_hit_volumes(path)?,
        None => kit,
    };
    let kit = match &config.fleet.territory_plots_file {
        Some(path) => kit.with_territory_plots(path)?,
        None => kit,
    };
    let kit = Arc::new(
        match &config.fleet.builds_file {
            Some(path) => kit.with_builds(
                path,
                config.fleet.build_source,
                config.fleet.build_seed,
                settings.bots,
            )?,
            None => kit,
        }
        .with_start(config.fleet.start_at),
    );
    nw_common::tls::install_crypto_provider();
    let http = config
        .connect_address
        .map_or_else(
            || Ok(Vec::new()),
            |address| host_overrides(&[&config.login_url, &config.game_url], address),
        )?
        .into_iter()
        .fold(reqwest::Client::builder(), |builder, (host, address)| {
            builder.resolve(&host, address)
        })
        .build()
        .map_err(|error| error.to_string())?;
    let certificate = std::fs::read(&config.certificate_file)
        .map_err(|error| format!("{}: {error}", config.certificate_file.display()))?;
    let trusted = Arc::new(DtlsClientConfig::new(&certificate).map_err(|error| error.to_string())?);
    let mtu = config.mtu;
    let new_client: NewClient = Arc::new(move |token| RepClient::new(&trusted, mtu, token, 0));
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let run = runtime.block_on(async {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        if settings.duration.is_none() {
            tokio::spawn(stop_when_stdin_closes(stop.clone()));
        }
        tokio::spawn(stop_on_signal(stop));
        let before = ProcessUse::now();
        let started = Instant::now();
        let run = run_fleet(
            &http,
            Arc::clone(&settings),
            new_client,
            Arc::new(move |seat| kit.bot(seat)),
            stopped,
            |line| println!("{line}"),
        )
        .await;
        let (after, took) = (ProcessUse::now(), started.elapsed());
        let mut checks = run.sim_checks(&settings.metrics_urls);
        for board in &config.fleet.leaderboards {
            checks.extend(read_board(&http, &settings.game_url, board).await);
        }
        (run, checks, before, after, took)
    });
    // A read of an open standard input would hold the end of the program.
    runtime.shutdown_background();
    print_run(&run.0, &run.1, run.2, run.3, run.4)
}

/// The fleet settings of `config`, with `bots` in place of its count when given.
fn fleet_settings(
    config: &BotConfig,
    bots: Option<usize>,
    password: String,
) -> Result<FleetSettings, String> {
    let bots = bots.unwrap_or(config.fleet.bots);
    if bots > MAX_BOTS {
        return Err(format!("at most {MAX_BOTS} bots"));
    }
    Ok(FleetSettings {
        bots,
        account_prefix: config.fleet.account_prefix.clone(),
        character_prefix: config.fleet.character_prefix.clone(),
        creation_params: bot_creation_params(&config.fleet.backstory)
            .ok_or("the creation settings of the backstory do not write")?,
        password,
        login_url: config.login_url.clone(),
        game_url: config.game_url.clone(),
        bots_per_second: config.fleet.bots_per_second,
        duration: config.fleet.duration(),
        registration_timeout: Duration::from_secs(config.registration_timeout_seconds),
        metrics_urls: config.fleet.metrics_urls.clone(),
        udp_buffer_bytes: config.fleet.udp_buffer_bytes,
        reconnect: config.fleet.reconnect,
        relog_after: config
            .fleet
            .relog_minutes
            .map(|minutes| Duration::from_secs(minutes * SECONDS_PER_MINUTE)),
    })
}

/// Sets `stop` once the standard input closes (the admin panel's stop).
async fn stop_when_stdin_closes(stop: tokio::sync::watch::Sender<bool>) {
    let mut sink = tokio::io::sink();
    // The copy ends at the end of the input, or at its first error: both mean stop.
    let _ = tokio::io::copy(&mut tokio::io::stdin(), &mut sink).await;
    let _ = stop.send(true);
}

/// Sets `stop` on Ctrl-C or SIGTERM, also in a timed run: every bot logs out and reports.
async fn stop_on_signal(stop: tokio::sync::watch::Sender<bool>) {
    match nw_common::shutdown::stop_signal().await {
        Ok(()) => {
            println!("stopping: every bot logs out");
            // The receivers live as long as the run.
            let _ = stop.send(true);
        }
        Err(error) => println!("no stop signal: {error}"),
    }
}

/// Prints each bot's errors, the sim checks and the process use; fails when a bot did not
/// finish or a check failed.
fn print_run(
    run: &FleetRun<BotReport>,
    checks: &[Check],
    before: Option<ProcessUse>,
    after: Option<ProcessUse>,
    took: Duration,
) -> Result<(), String> {
    let errors = error_kinds(run.bots.iter().filter_map(|bot| bot.error.as_deref()));
    for (error, count) in &errors {
        println!("{count} bots stopped: {error}");
    }
    for (seat, build) in run
        .bots
        .iter()
        .enumerate()
        .filter_map(|(seat, bot)| Some((seat, bot.build.as_deref()?)))
    {
        println!("bot {seat} build: {build}");
    }
    for (seat, bot) in run.bots.iter().enumerate() {
        if let Some(refused) = &bot.setup_refused {
            println!("bot {seat} setup refused: {refused}");
        }
        if let Some(refused) = &bot.dress_refused {
            println!("bot {seat} build step refused: {refused}");
        }
        for stop in &bot.tour {
            println!("bot {seat} tour {stop}");
        }
        for game in &bot.games {
            println!("bot {seat} game: {game}");
        }
        for dungeon in &bot.dungeon {
            println!("bot {seat} dungeon: {dungeon}");
        }
        for why in &bot.reconnects {
            println!("bot {seat} logged in again after: {why}");
        }
        for quest in &bot.quests {
            println!("bot {seat} quest {quest}");
        }
        for step in &bot.diary {
            println!("bot {seat} step {step}");
        }
        for seen in &bot.sight {
            println!("bot {seat} saw {seen}");
        }
        for area in &bot.areas {
            println!("bot {seat} reported {area}");
        }
        for lead in &bot.ways {
            println!("bot {seat} way lead: {lead}");
        }
        for grown in &bot.growth {
            println!("bot {seat} grew: {grown}");
        }
        for verdict in &bot.verdicts {
            println!("bot {seat} result {verdict}");
        }
        let played: Vec<String> = error_kinds(bot.played.iter().map(String::as_str))
            .into_iter()
            .map(|(recipe, count)| format!("{recipe} {count}"))
            .collect();
        if !played.is_empty() {
            println!("bot {seat} played: {}", played.join(", "));
        }
    }
    let count = |test: fn(&BotReport) -> bool| run.bots.iter().filter(|bot| test(bot)).count();
    println!(
        "bots {} registered {} in game {} done {} closed by the server {} dead {} respawns {} \
         reconnects {}",
        run.bots.len(),
        count(|bot| bot.registered),
        count(|bot| bot.in_game),
        count(|bot| bot.done),
        count(|bot| bot.closed_by_server),
        count(|bot| bot.dead),
        run.bots.iter().map(|bot| bot.respawns).sum::<u32>(),
        run.bots
            .iter()
            .map(|bot| bot.reconnects.len())
            .sum::<usize>(),
    );
    if let (Some(before), Some(after)) = (before, after) {
        let mib = |bytes: u64| bytes as f64 / f64::from(1 << 20);
        println!(
            "process: {:.1} MiB resident before the first bot, {:.1} MiB after the run, {:.1} s \
             CPU in {:.1} s",
            mib(before.resident_bytes),
            mib(after.resident_bytes),
            after.cpu_seconds - before.cpu_seconds,
            took.as_secs_f64()
        );
    }
    let mut failed = errors.values().sum::<usize>() + run.bots.len() - count(|bot| bot.done);
    for check in checks {
        println!(
            "{}: {}",
            check.name,
            if check.passed { "passed" } else { "FAILED" }
        );
        failed += usize::from(!check.passed);
    }
    if failed > 0 {
        return Err(format!("{failed} bots or checks failed"));
    }
    Ok(())
}

/// The client's input list: `{"inputs": [name, ...]}`.
#[derive(serde::Deserialize)]
struct InputList {
    inputs: Vec<String>,
}

/// The input names of the client's input list at `path`, by number.
fn read_input_names(path: &Path) -> Result<Vec<String>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str::<InputList>(&text)
        .map(|list| list.inputs)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// The captures folder: `NW_CAPTURES_DIR`, else [`DEFAULT_CAPTURES_DIR`].
fn captures_dir() -> PathBuf {
    std::env::var_os(CAPTURES_DIR_ENV)
        .map_or_else(|| PathBuf::from(DEFAULT_CAPTURES_DIR), PathBuf::from)
}

fn read_retail(path: &Path) -> Result<Vec<u8>, String> {
    if !is_retail_capture_path(path) {
        return Err(format!("{}: not a retail capture", path.display()));
    }
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn check(dir: &Path) -> Result<(), String> {
    let recipes = read_recipes(dir).map_err(|error| error.to_string())?;
    let mut failed = 0_usize;
    let mut catalog = 0_usize;
    for recipe in &recipes {
        if recipe.status == RecipeStatus::Unknown {
            println!(
                "{}\tunknown\t{}",
                recipe.name,
                recipe.unknown.as_deref().unwrap_or_default()
            );
            continue;
        }
        let mismatches = check_against_capture(recipe, &captures_dir())?;
        if mismatches.is_empty() && recipe.status == RecipeStatus::Catalog {
            catalog += 1;
            println!("{}\tpassed\t{NOT_FROM_RETAIL}", recipe.name);
        } else if mismatches.is_empty() {
            println!("{}\tpassed", recipe.name);
        } else {
            failed += 1;
            println!("{}\tFAILED\t{} differences", recipe.name, mismatches.len());
            for mismatch in &mismatches {
                println!("\t{:?}\t{}", mismatch.frame, mismatch.what);
            }
        }
    }
    if failed > 0 {
        return Err(format!("{failed} recipes failed their gate"));
    }
    PreparedSends::prepare(&recipes, &captures_dir())?;
    println!("every message of the built recipes has known fields");
    println!("{catalog} of the passed recipes: {NOT_FROM_RETAIL}");
    Ok(())
}

/// The channel and the reliable flag of the first input of connection `id`.
fn input_channel(bytes: &[u8], id: ConnectionId) -> Result<Option<(u8, bool)>, String> {
    let messages = nw_capture::connection_messages(bytes, id).map_err(|error| error.to_string())?;
    Ok(client_bot::scan::client_sends(&messages.messages)
        .into_iter()
        .find(|send| send.type_index == nw_messages::RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX)
        .map(|send| (send.channel, send.reliable)))
}

/// Every connection of the ledger `bytes`.
fn connection_ids(bytes: &[u8]) -> Result<Vec<ConnectionId>, String> {
    Ok(connections(bytes)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|span| span.id)
        .collect())
}

/// The server's answers to `recipe` played at `at_ms` in the messages `ours`, against the
/// answers of its retail stretch: one line per difference in kind. The two stretches are equally
/// long. `retail_ledgers` keeps each retail ledger read.
fn answer_differences(
    recipe: &Recipe,
    at_ms: u64,
    ours: &[nw_capture::RawMessage],
    retail_ledgers: &mut BTreeMap<String, Vec<u8>>,
) -> Result<Vec<String>, String> {
    let proof = &recipe.proof;
    if !retail_ledgers.contains_key(&proof.ledger) {
        let bytes = read_retail(&captures_dir().join(&proof.ledger))?;
        retail_ledgers.insert(proof.ledger.clone(), bytes);
    }
    let id = proof.connection_id().map_err(|error| error.to_string())?;
    let retail = nw_capture::connection_messages(&retail_ledgers[&proof.ledger], id)
        .map_err(|error| error.to_string())?
        .messages;
    let length_ms = proof.to_ms.saturating_sub(proof.from_ms);
    Ok(differences(
        &server_answers(ours, at_ms, at_ms.saturating_add(length_ms))?,
        &server_answers(&retail, proof.from_ms, proof.to_ms)?,
    ))
}

/// The live gate of a fleet run: each connection of `ledgers` holds `course` or
/// `partner_course` (when given) in order, and with `answers` the server answered each recipe
/// as retail did, in kind.
fn played(
    dir: &Path,
    course: &[String],
    partner_course: &[String],
    answers: bool,
    ledgers: &[PathBuf],
) -> Result<(), String> {
    let mut retail_ledgers = BTreeMap::new();
    let recipes = read_recipes(dir).map_err(|error| error.to_string())?;
    let named = |names: &[String]| -> Result<Vec<&Recipe>, String> {
        names
            .iter()
            .map(|name| {
                recipes
                    .iter()
                    .find(|recipe| &recipe.name == name)
                    .ok_or_else(|| format!("{name}: no recipe has this name"))
            })
            .collect()
    };
    let courses: Vec<Vec<&Recipe>> = [course, partner_course]
        .into_iter()
        .filter(|names| !names.is_empty())
        .map(named)
        .collect::<Result<_, _>>()?;
    let mut failed = 0_usize;
    for ledger in ledgers {
        let bytes =
            std::fs::read(ledger).map_err(|error| format!("{}: {error}", ledger.display()))?;
        for id in connection_ids(&bytes)? {
            let (reads, sends) = retail_stretch(&bytes, id, 0, u64::MAX)?;
            let tries: Vec<Vec<Played>> = courses
                .iter()
                .map(|course| find_played(course, &reads, &sends))
                .collect();
            let missing = |tried: &Vec<Played>| {
                tried
                    .iter()
                    .filter(|played| matches!(played, Played::Missing { .. }))
                    .count()
            };
            let Some((index, best)) = tries
                .iter()
                .enumerate()
                .min_by_key(|(_, tried)| missing(tried))
            else {
                continue;
            };
            let label = format!("{} {}:{}", ledger.display(), id.context, id.number);
            let messages = if answers {
                nw_capture::connection_messages(&bytes, id)
                    .map_err(|error| error.to_string())?
                    .messages
            } else {
                Vec::new()
            };
            let mut passed = missing(best) == 0;
            let mut lines = Vec::new();
            for (recipe, played) in courses[index].iter().zip(best) {
                match played {
                    Played::At { time_ms } => {
                        let differ = if answers && recipe.status == RecipeStatus::Catalog {
                            lines.push(format!(
                                "\t{}\tanswer not judged: {NOT_FROM_RETAIL}",
                                recipe.name
                            ));
                            Vec::new()
                        } else if answers {
                            answer_differences(recipe, *time_ms, &messages, &mut retail_ledgers)?
                        } else {
                            Vec::new()
                        };
                        passed &= differ.is_empty();
                        let answered = if differ.is_empty() {
                            ""
                        } else {
                            ", answers differ"
                        };
                        lines.push(format!("\t{}\tat {time_ms}{answered}", recipe.name));
                        lines.extend(differ.iter().map(|line| format!("\t\t{line}")));
                    }
                    Played::Missing {
                        nearest_ms,
                        mismatches,
                    } => {
                        lines.push(format!(
                            "\t{}\tmissing, nearest at {nearest_ms:?}",
                            recipe.name
                        ));
                        lines.extend(mismatches.iter().map(|mismatch| {
                            format!("\t\t{:?}\t{}", mismatch.frame, mismatch.what)
                        }));
                    }
                }
            }
            if passed {
                println!("{label}\tpassed\tcourse {}", index + 1);
                continue;
            }
            failed += 1;
            println!("{label}\tFAILED\tcourse {}", index + 1);
            for line in lines {
                println!("{line}");
            }
        }
    }
    if failed > 0 {
        return Err(format!(
            "{failed} connections did not play their course or answer as retail"
        ));
    }
    Ok(())
}

fn scan(
    ledger: &Path,
    connection: Option<ConnectionId>,
    from_ms: u64,
    to_ms: u64,
) -> Result<(), String> {
    let bytes = read_retail(ledger)?;
    let ids: Vec<ConnectionId> = match connection {
        Some(id) => vec![id],
        None => connection_ids(&bytes)?,
    };
    for id in ids {
        let (reads, sends) = retail_stretch(&bytes, id, from_ms, to_ms)?;
        println!(
            "# connection {}:{} frames {}",
            id.context,
            id.number,
            reads.len()
        );
        if let Some(input) = input_channel(&bytes, id)? {
            println!("# input channel {} reliable {}", input.0, input.1);
        }
        for read in &reads {
            println!(
                "{}\t{}\t{}\t{:?}\t{:?}\t{:?}\t{}\textra {:?}\tmissing {:?}\tview {:?}{}",
                read.frame.time_ms,
                read.frame.record,
                read.frame.counter,
                read.controls.keys,
                read.controls.activity,
                read.frame.stick,
                u8::from(read.frame.interaction),
                read.extra,
                read.missing,
                read.frame.view,
                read.frame
                    .object
                    .as_ref()
                    .map(|object| format!("\tobject {object}"))
                    .unwrap_or_default()
            );
        }
        for send in &sends {
            println!(
                "{}\t{}\tsend {} channel {} reliable {}",
                send.time_ms, send.record, send.type_index, send.channel, send.reliable
            );
        }
    }
    Ok(())
}
