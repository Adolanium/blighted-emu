// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sim`: the world simulation of one cell.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// The allocator of the process: it gives freed memory back to the system. With the system's
/// own allocator a sim kept the memory of the content tables it reads and drops at its start
/// (544 MB of 2.3 GB for an open world sim, measured 2026-11-28).
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The committed example configuration.
const DEFAULT_CONFIG: &str = "config/sim.toml";

#[derive(Parser)]
#[command(
    name = "sim",
    about = "World simulation of the Blighted New World emulator."
)]
struct Cli {
    /// Configuration file. The world database password comes from the variable it names.
    #[arg(long, default_value = DEFAULT_CONFIG)]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Serves the level until Ctrl-C (the default).
    Serve,
    /// Plays every quest of the level with a test character in a world of its own (no database,
    /// no bus) and writes which quests end and where each other one stops.
    QuestWalk {
        /// The report file (Markdown).
        #[arg(long)]
        report: PathBuf,
        /// Only the quests whose id starts with this text (any case).
        #[arg(long)]
        only: Option<String>,
    },
    /// Measures where the time of the loop thread goes: a crowd in one town and single players
    /// at mob camps, in a world of its own (no database, no bus).
    LoopBench {
        /// Players in the town.
        #[arg(long, default_value_t = 200)]
        town_players: u32,
        /// Where the town is: east and north, in metres (Monarch's Bluffs).
        #[arg(long, num_args = 2, default_values_t = [7380.0, 3700.0])]
        town: Vec<f32>,
        /// Players at mob camps all over the map, one at each.
        #[arg(long, default_value_t = 200)]
        camp_players: u32,
        /// The camp of the first of them, in the order of the level.
        #[arg(long, default_value_t = 0)]
        first_camp: u32,
        /// Layers in the process: the players are on the first, the others show the memory that
        /// one more layer takes.
        #[arg(long, default_value_t = 1)]
        layers: u32,
        /// Ticks measured.
        #[arg(long, default_value_t = 300)]
        ticks: u32,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => sim::run::serve(&cli.config),
        Command::QuestWalk { report, only } => {
            sim::quest_walk::walk(&cli.config, &report, only.as_deref())
        }
        Command::LoopBench {
            town_players,
            town,
            camp_players,
            first_camp,
            layers,
            ticks,
        } => sim::loop_bench::run(
            &cli.config,
            &sim::loop_bench::BenchLoad {
                town_players,
                // The option takes exactly two values.
                town: [town[0], town[1]],
                camp_players,
                first_camp,
                layers,
                ticks,
            },
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            let mut cause = std::error::Error::source(&error);
            while let Some(inner) = cause {
                eprintln!("  caused by: {inner}");
                cause = inner.source();
            }
            ExitCode::FAILURE
        }
    }
}
