# Contributing

Thank you for your help with the emulator.

## Branches

- Make all contributions to the `dev` branch. Open pull requests against `dev`.
- Do not open pull requests against `main`. `main` changes only when `dev` is merged into it.
- Make a branch from `dev` for your work, for example `feature/<name>` or `fix/<name>`.

## Before a pull request

Run the full check and make sure that it passes:

```bash
just check
```

This runs the game data guard, `cargo fmt`, `cargo clippy`, the workspace tests, `cargo deny` and
the script and web tests.

## Commits

- Use the form `<type>(<scope>): <subject>`. The types are `feat`, `fix`, `docs`, `style`,
  `refactor`, `test`, `chore` and `perf`.
- Write the subject in the imperative, with 50 characters or fewer and no closing period.
- Add a body for a larger change. Wrap it at 72 characters.
- Keep each commit to one change.

## Rules

Read the [rules for contributors](README.md#rules-for-contributors) in the README. In short: never
commit game files, captures or secrets, and never connect a changed client to Amazon's servers.

## Work with an AI agent

You can use an AI agent to write a change or a pull request. Give it this file first. The rules
below are for agents and people. Most bad pull requests break one of them.

### Proof before a change

- A change to game behaviour needs one direct proof of how the retail game does it: a client
  function of build 25810808 (its `FUN_` name), a retail capture (its name and the time in it), a
  client trace line or a server log line. Write the proof in the code comment or the commit.
- A result of a tool (a script, a count, a replay, a test) is no proof by itself. First run the
  tool on a case with a known right answer. Then confirm the fault with one direct proof.
- Mark each fact in a comment as `Observed`, `Inferred` or `Unknown`. An inferred value or a
  guess never changes game code by itself.
- A change must not make worse a thing that matches retail now. Give the numbers before and after.
- A test counts as proof only when it names its retail source (capture and time, client trace or
  client function). A green test that does not name one proves nothing about retail. Automated
  tests still run as a check, but live play by a person in the real client is the final judge for
  in-game behaviour because test tools and harnesses can be outdated or broken.

### Player movement

- The server computes the player's movement. It moves the body by the keys and the actions of each
  input record of the client, and by the level's physics (`SimWorld::move_players` in
  `bins/sim/src/world/player_input.rs`). The camera of a record gives only the look direction.
  The server never takes the body's place from the client.
- Players run the client's own compiled Slayer script (`nw_sim_core::slayer_script`, the functions
  of `combat/player-script.bin`). The CAGE behaviour trees are for mobs and NPCs only. Never move
  a player by a CAGE tree.
- The client pulls its own player to the server's place past the retail limits:
  `nw_messages::correction::CorrectionLimits::RETAIL` (0.01 m, at rest 0.3 m on the ground plane
  and 0.5 m in height, all of the gap past 1.0 m). Never add a second, looser set, and never change
  these limits in the client patch (`scripts/patch-client.py`). A gap that the retail client
  corrects is a server fault: fix the server.
- The game pad stick and the keyboard keys are two paths. A fix for the stick must not change the
  movement by keys.

### Time

- The server runs 30 ticks per second (`nw_sim_core::tick::TICKS_PER_SECOND`). `TICK_MS` is 34:
  it is 1000 / 30, rounded up. For a time on the retail clock, count whole ticks of 1/30 s
  (3 ticks are 100 ms, not 102 ms).
- Retail is 30 Hz too. Its server sends about 60 datagram bursts a second, but one mob or player
  gets a new state about every 33 ms of server time; the 16 ms sends in between repeat the last
  state (measured on raw retail recordings, 2026-12-27).
- A player's state, its script's now and the cooldowns it starts take one time: when the
  gateway got the input message, at most 100 ms old (`record_time` in `bins/sim/src/world.rs`).
  Retail does the same. Do not stamp player states by the client's frame times: that rule was
  wrong.

### Mob movement

- The map of the places where a mob body can stand is `nw_sim_core::walk_map`
  (`crates/nw-sim-core/src/walk_map.rs`). The sim and the check tool use this same code. Change it;
  never write a second map check or builder.
- The sim uses the map by default (`mob_walk_map` in `config/sim.toml`). Tests on the real level
  use the map when `NW_TEST_WALK_MAP=1` is set.
- Do not change the step height or the line of sight of a mob alone. Each change of that kind
  broke a proven test before.
- After a change to mob movement, run the new and the changed tests with the walk map on and off,
  then `just test-sim-fast`.

### Build and test

- Run each cargo command through `scripts/cargo-low.sh <cargo arguments> -j 8`. It holds a shared
  build lock and a memory cap, so one build runs at a time. Do not let an agent start two builds
  at once.
- Write all the code of a change first. Then build once and run the tests once.
- The sim tests: `just test-sim-fast` (the quick group) and `just test-sim-slow` (the real level
  and retail data, walk map off and on).
- The game data tables come from your own game install: set `NW_GAME_DIR`, then run
  `just content`. `just content-status` shows the old tables. Never commit the tables.

### Progress page

- After a fix, update `docs/progress.json`. Give each check the proof it really has: `live`,
  `bots`, `tests`, `code` or `none`. A check is proven only with `live` or `bots`. Never call a
  feature done while one of its checks is open.

### Names and words

- Never put the name of a player, a character or an account in a file, a commit or a pull
  request. Write "a player". Tests use made-up names.
- Never name another emulator project or an outside group.
- A fix for a bug from our Discord names the bug in plain words in the commit body
  (`discord bug: <the bug>`), with its thread on the next line (`discord thread: <id>`).
