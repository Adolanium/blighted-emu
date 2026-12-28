# The admin site

`blighted-admin` is the team's web tool for the game servers: it shows the live world, acts on
players, edits the game data, and reads capture files.

## Start it

```bash
cargo build --release -p blighted-admin
target/release/blighted-admin serve
```

It reads `config/blighted-admin.toml` (another file with `--config`) and serves
http://127.0.0.1:9180. On this PC there is no login (local mode). On a server, `[access]` turns on
the login (Discord when `[access.discord]` is set), and `[access.relay]` serves the site through a
relay on another machine.

The pages read the files that `just content` (or `just bundle`, `just world`, `just design` and
`just collision`) writes into the build folder `<content folder>/<build>/`, the map tiles
that `just map-tiles` writes into `<content folder>/map/`, and the item icons that
`just item-icons` writes into `<content folder>/item-icons/`. The content folder is
`NW_CONTENT_DIR`, default `local-data/content` (README, "Where the content folder lives"). Live,
GM and the gives of Gear need the game servers running (`[live]` in the configuration).

## The pages

The tab bar at the top opens each page. The button at its right end switches night and day.

### Home

- World: the level, the world size, the ocean level and the map tiles.
- Server: the machine the admin runs on (the game machine when the site is served through the
  relay): memory used of the total, memory use, processor cores and processor use (all cores
  together), with a bar for each. It reads them again every 3 seconds, from Linux's `/proc`; on
  another system they show Unknown.
- A card for each page.

### Live

The world map with every sim, player, bot and mob, live.

- Server standings (top right): each sim with its state and player count, then the main figures.
  In a world with more than one layer, each open-map sim also shows its layer.
  An instance sim shows the game mode of the instance it runs (for example `inst-3 ·
  QuestGawain`) and the names of its players. A sim marked "no snapshots" has players but sends
  no snapshot (its `admin.snapshot_interval_ms` is 0): its players are in no list, and GM commands
  cannot reach them. The director starts each instance sim with the snapshot interval of the
  open-map sims, so this shows only when those sims send none either.
- The tool column (left): Selected, Events, Players, GM tools, Server and Key. One opens at a time.
- Click a player, bot or mob on the map (or a row of Players) to select it. Selected then shows it
  and the GM controls for it.
- Players has two tabs. "In the game" shows the players on every sim now (open world, tutorial
  and instance sims), dead ones too, each with its sim and, on an instance sim, the game mode of
  the instance. A player of an instance on another level (an expedition) is in the list but not
  drawn on the world map. "All characters" shows every character of the world, in the game or
  not, 25 to a page (Previous and Next under the list), with the count of all of them: type a
  part of a name to find one. Each page is read from the server, so the last page holds the last
  character also in a world of tens of thousands. It needs `[staff]` in the configuration (the
  VM's agent config too: a
  deploy does not copy that file). Pick a character that is not in the game to move it: the move
  form opens above the list; click a place (or type x, y and z), give a reason and press Move.
  The character starts at that place at its next login. Use it for a player whose game cannot
  load its place. A character in the game is selected as on "In the game", with its GM controls.
  The move needs the game master role and writes an audit row.
- Layers (top right): the ground (map, relief, or relief over the map) and the spawn points to
  show: Mob spawns, Gatherables and Landmarks. Zoomed out, each 256 m square is coloured by how
  many it holds; zoomed in, each point shows. Click a point to see what it is and where.
- World (top right, only when the world has more than one layer): the layer the map shows. A layer
  is a whole copy of the open world with its own players and mobs. The list says how many players
  each layer has and whether it is full. The map then shows the sims, players and mobs of that
  layer, and a GM mob spawn or event starts there. Players lists the players of all layers.
- Right-click the map to put that point in the GM mob spawn fields and to pick its map block.
- Map blocks (in GM tools): pick a block of the map and the sim that takes it, then press Move the
  block. The players in it stay in the game. The world director refuses it while players fight in
  an event or take a fort in the block.
- Bots (bottom): start test bots in batches of 1, 10, 100 or 1000, or stop them all.

### GM

- Players online: everyone in the game now, on every sim, instance sims included (`name · sim ·
  game mode · state`). Pick one to get their controls: teleport, heal, god mode, send out of
  instance (back to where the player entered an expedition or other instance from), kill, kick,
  give or take items, start a quest, set the level, give experience, set weapon mastery, set
  coins. A teleport or a send out of instance of a dead or downed player first brings it back to
  life, as Heal does: a dead client stays on its death screen, and the game server moves no dead
  player out of an instance.
- Teleport (also in GM tools on the Live page), for the picked player:
  - Type x, y and z and press Move.
  - Other players: each one's position and distance, with Bring here (moves that player to the
    picked one) and Go to (moves the picked one to that player). Bring everyone here moves every
    other player to the picked one; bots are left where they are.
  - Places: every settlement, outpost, fort, spirit shrine, expedition, raid and trial entrance of
    the world, by region, with its name from the game data. Type a name or region, or pick a kind,
    to find one. Click a place and the player goes there at once. A fort is named after its
    region. An entrance whose dungeon the game server cannot name is not in the list (the same
    entrances cannot open their dungeon in the game either).
  - Layer (only when the world has more than one): Move to this layer puts the player at the same
    place on another layer, with no wait time and also when that layer is full.
  - Only players who are online can be moved.
- Ban an account: by login name, Discord user id or Discord username. A banned account cannot log
  in.
- Maintenance (game master): type the minutes and press Start. The notice goes to the world
  director. From then until Cancel or the stop of the servers, the director refuses every login
  and resume and gives the login queue no free place, as when the servers are not there, and
  each sim refuses every handoff. Each cell table carries the time left, so every sim follows
  the countdown, also a sim that starts during it. The players get a system chat line with the
  time left at the start and at each mark of `maintenance_marks_s` (`config/sim.toml`). At the
  end each sim saves each player and ends its connection with no message, as at a stop of the
  servers: the client keeps its own reconnect. Cancel stops the countdown, the players get a
  line that says so, and logins open again. A new Start replaces a running countdown. A restart
  of the director during a countdown ends the countdown.
- Admin ranks (head admin only): who may use the site. A CSR (the moderator role) may kick, and
  on the Staff page see the reports, warn and mute. A game master may do every other GM command,
  bans and jails. A head admin (the admin role) may also set ranks and roll back coins and items.
- Audit log: every GM command, every staff action and every admin login.

### Gear

What a player wears and carries, and every item of the game to give. It needs the game master
rank.

- Player: type a part of a name and pick the player. Players in the game come first. With
  `[staff]` in the configuration the list also has the characters that are not in the game;
  without it, only the players in the game. Show bots adds the bots.
- Their items: what the player wears and what is in the bags, each with its icon, name, slot,
  tier, gear score and count. Find in their items filters the list. Press Remove on an item (for
  a stack, type the number first) and confirm. The remove takes from that one stack only, and
  the list is read again. It works for a player in the game, and with `[staff]` for a character
  that is not in the game (it changes the saved items). The remove is a GM command and writes
  an audit row.
- Give items: the list holds every item the game servers can give: weapons, armour, jewellery,
  tools, potions and food, recipes and schematics, resources and ingredients, ammunition, dyes,
  quest and event items, and the housing items (furniture). Each shows its English name, its id,
  its group, tier, gear score, rarity and stack size, and its icon when `just item-icons` wrote
  it. Items with a name in the game come first. The game data has no icon for some items (for
  example the weapons of mobs).
- Find items: type a part of a name or an id, or pick a category and a family (the trading
  groups of the game data; an item with none is in the group of its item type), a tier, a
  rarity, or a gear score range. 60 items show on a page (Previous and Next).
- Click an item, type the quantity and press Give. The player must be in the game (the server
  puts the items in the bag). The line above the list shows the answer of the server (for
  example a full bag). The give is a GM command and writes an audit row. The item gets its gear
  score and perks from the game data. Take all removes every stack of that item from the player,
  worn ones too.

### Staff

The player reports, the world audit log and the staff actions. It needs `[staff]` in the
configuration (the world database of the `[live]` world and this machine's contact key file,
the one of `[auth] contact_key_file` of `edge-http`) and the global database of `[access]`.

- Reports: the reports players made, newest first. Show the open ones, the closed ones or all,
  by reason value or by the reported character. Pick one to see its proof (what the servers
  saved at the report) and to put the reported character into the act form. Close it with what
  staff did.
- Act on a player: a character id (from a report, a world audit row, or typed) and a reason.
  Every action writes an audit row with who did it, the target and the reason.
  - Warn: the player reads the warning as a system chat line. It must be in the game.
  - Kick: the sims save and close every player of the account.
  - Mute: for some minutes the account's chat lines go to nobody; the player reads how long the
    mute runs. 0 minutes lifts it.
  - Jail: for some minutes the account's players are held at the jail, a point of the open sea
    far from every coast (our choice). A player that leaves it (fast travel, respawn, swim) goes
    back at once. A player in a dungeon goes to the jail when it is back in the open world.
    0 minutes lifts it; the player then leaves by fast travel or the inn.
  - Ban: for some hours, or for good with no hours. The account's players leave the game and
    the account cannot log in until the ban ends. The GM page's Unban ends both kinds.
  - A mute, a jail and a ban stay over a log out: the servers read them at each join.
  - Show email and address (admin): the Discord email and the last login address of the
    account, opened with the contact key. The database keeps both sealed. Each read writes an
    audit row; the row never holds the values.
  - Clear the authenticator (admin): for a player who lost the app and the recovery codes. The
    next login needs no code.
- Login bans (game master): a ban of an address (an IPv6 address bans its /64 block), an email
  (Discord logins) or a Discord user id. Type the value, or leave it empty to take it from the
  account of the character in the act form. `edge-http` refuses a banned value at sign-up,
  login, the Discord login and Play, and ends the game sessions it matches. The list shows the
  opened values; Remove ends a ban. The audit row keeps the kind and a keyed hash, never the
  value.
- World audit log (game master): the GM commands the sims ran and the players they flagged. Pick
  a row to see its values.
- Coins and items (game master to see, admin to roll back): the coin and item changes of the
  character. Tick rows and roll them back: what the character got is taken (through its sim
  when it is in the game, from its saved coins and bag when not), and what it lost is given back
  at its next delivery round. A take of more than the character holds is refused and changes
  nothing. A row is rolled back once only. A give-back has the item's base values (the rows do
  not keep perks or gear score).
- Roles: the lowest role of each action. A higher role does all a lower one does.

### Creatures

The mobs of the world on a map (`/studio`). Each change is one small design file in `content/`.

1. Zoom in: each retail mob shows with its name and level. Click one for its card. Fill in a new
   level, how it acts (an AI profile) or its walk route (a path), then Save change. Remove this
   mob takes it out of the game. Add more like this starts new mobs of the same kind and level.
2. Right-click the map to place new mobs (New mobs). Type part of a name in the mob box to pick
   the mob. How a mob acts and Walk route make the files that mobs use by name.
3. Save. The file shows in Design files. The game does not change yet.
4. Apply (top right). It checks every design file, writes the merged game data and restarts the
   world. If a check fails, Problems lists it and Apply writes nothing. It says "Live in game"
   only when every sim has started again and sent its heartbeat.

How Apply restarts the world is the `restart` setting of `[studio]`:

- `pipe` (the default): through the control pipe of `just live` (`control_fifo`). When the pipe is
  not there (the stack was started another way), Apply saves and checks and says to restart the
  world yourself.
- `command`: runs `restart_command` (the program, then its arguments), for a stack that `just
  live` does not run.
- `none`: restarts nothing. The button then says "Save and check". Restart the world yourself.

On Windows the pipe does not exist: use `command` or `none`.

Every file format is in `content/README.md`.

### Records

Find a game data record (items, weapons, armor, consumables, perks, loot tables, mobs, NPCs,
quests, quest tasks) and change its fields. Each field shows its game value, then a box for your
value. The main fields of the kind (for a mob: name, type, health, damage, loot) are on top; the
rest are under All fields. A change is saved as a design file; Apply on Creatures puts it in the
game. Mobs with no loot lists the mobs that drop nothing.

### Issues

What is broken, and who is fixing it (`/issues`). The list is in the global database, so it works
on every site that has one (`[access] global_database`); a site without one says so.

- Add an issue: one line, how to see it, and links (a commit, a Discord thread).
- Change its status (new, seen again, being fixed, fixed, not a bug), or Take it.
- Import: the outside list of `[issues] import_url` (off by default; our triage ledger gives
  that shape), and one GitHub issue by its address. A second import changes the same rows and
  keeps who took them.

The page has two more tabs; the top line is "What is broken, what is missing, and what to record
next."

- **Coverage** (`[coverage] capture_index`): one row per message type and side. Retail comes
  from the capture index (retail ledgers only, a copy counted once). Our side comes from what
  the sims did, not from the code: each sim counts the client messages it handled, dropped
  ("ignored client message") or could not read, and the server messages it sent, by type
  (`sim_wire_messages_total{way,type}` on its metrics page, from its last start). The live panel
  reads those pages. The proof comes from retail-bot runs (`[coverage] judge_runs`, the folder
  of the `retail-bot run --out` folders): a run passed when its report says `START DIFFERS
  none` and `FIRST DIVERGENCE none`; its types are those of its `bot-ledger.bin`. States: no
  retail recording, retail has it and our server does not, works but not proven, works and
  proven, our side not read (no sim page shows counts). A row in no run is "Not judged".
  Click a row to see on the map where retail saw that type (see "Where retail saw it" below).
- **Record next**: the types with fewer than 3 retail recordings, in two groups of up to 20: the
  types no retail recording has, then the types only one or two have. Fewest first, with steps:
  the place it was recorded before and how many minutes to record there, else what the packet
  catalog says to do. A type of the second group also says where retail saw it ("Retail saw it
  near Corinth (12) ...") and has "Show on the map". Bundle member classes (`...ReplicatedState`)
  are not message types and have no row.

Where retail saw it: for each retail recording of the capture index, the site takes the place of
the recording player when each message type came (the player's own track, the nearest point
within 30 seconds), one spot per type and minute, at most 10 per type and recording and 2,000 per
type. The map of a spot:

- The map the last level message (`LevelInfoChangedMsg`, 1635) of the recording named before it.
- Before the first level message (a recording that started after its last map change, 892 of
  the 1,252 on the team PC): the level whose floors carry the player's path. Floors are the
  solids of each level's collision file, and the terrain for the open world; a point stands on
  a floor when it is at most 1 m under it or 6 m over it (jumps, stairs, floors the file does not
  hold), and a level is the path's when it carries at least half of the path and a quarter more
  than any other level. On the recordings whose level message names their map, this rule chose
  the named map 497 times, no map 50 times, and another map 37 times; 34 of those 37 were
  recordings of that same instance, where the level message came a little before or after the
  player changed map.
- A level message comes a little before or after the player changes map, and a recording may
  end back in the open world with no message. So a spot that the floors of its named map do not
  carry takes the one other map that does, among the maps its recording named and the open
  world.

The page:

- **Map**: the maps where retail saw the type, with their counts; the map with the most spots
  shows first. Instance maps have their English names from the game data (the display name of
  their game mode, else their territory), else their level folder.
- The open world: pins on the world map (orange). A spot whose map was not found is a grey pin.
  "Near" names the towns, outposts, forts and shrines nearest the most pins.
- An instance (expedition, trial, raid, arena, Outpost Rush): pins on its floor plan, drawn from
  its level collision file around its spots: each pixel is the highest floor at most 3 m over the
  highest spot, lighter when higher, dark at walls and drops (the plan leaves out the 2 % of
  spots farthest out on each side). A plan is drawn once per capture index version and map (a
  second or two).
- Click a pin to open its recording in the Captures replay at that time (a new tab).
- The first build reads every retail recording once (about two minutes for 1,252 recordings on
  the team PC, with each level collision file read once) in the background; the page says how
  far it is. The result is saved next to the capture index (`capture-index.spots.tsv`) for that
  version of the index only, so a restart reads it in seconds and a new capture index builds
  again. The build holds the collision files of every level while it runs (the admin grew by
  about 330 MB on the team PC).

### Captures

Watch a recording again. Recordings are the capture files (`ledger.bin`) under the captures
folder (`local-data/captures`, or the folder picked on the Settings page). A site behind a relay
serves no capture data. An address with `?session=<id>&at=<ms>` opens that recording at that
time (the pins of the Issues page use it).

- The list on the left shows the retail recordings. Recordings that are not retail (the folder
  `Not Retail Captures`, or a name with `not-live-retail`) are hidden: tick "Show non-retail
  recordings" to see them. Each one is marked "not retail": it is never proof of retail.
- Click a recording to open it. "On the map" lists what has places in it: the recording player is
  "player 1", the rest are numbered things (a capture names no one, and the page shows no names).
  Click a row, or a dot on the map, to pick it: the view follows it and its path shows.
- The time bar: Play or Pause, the speed (1×, 3×, 7×, 12×, 20×), and a bar to drag. A jump
  rebuilds what was present at that time from the nearest saved state (one every 10 seconds of
  the recording), so a jump shows the same places as playing up to that time.
- Map or 3D (top right of the view). The 3D view shows the ground, rocks, cliffs, buildings,
  trees and the sea around the camera (see below). Left-drag turns,
  right-drag moves, the wheel zooms, `R` puts the camera behind the picked thing.
- An expedition or other instance plays on its own map. Its places are still drawn on the open
  world map, where they do not match.
- The tabs under the view: the message types, the messages, the bytes of one message, where the
  decoder stopped, and a compare of two recordings. The message list follows the time bar, and a
  click on a message moves the time bar to it.

The 3D world:

- The ground is coloured by height over the sea and by slope: seabed, shore, grass, highland, bare
  peaks and cliffs (our choice of bands). It comes in three rings around the camera: 2 m faces out
  to 256 m, 8 m faces out to 1 km, and 32 m faces out to 4 km, into the fog. Each ring loads
  again on its own when the camera has moved a quarter of its size.
- Rocks, cliffs, buildings and props are solid grey shapes from the level collision file. They
  load in 256 m squares out to 512 m from the camera; a square stays loaded while it is near, so
  a move only fetches the new squares. The squares next to the camera get up to 60,000 triangles
  each, the farther ones 12,000; past that the largest shapes are kept, so far away the small
  props drop out first.
- Trees and bushes are the tree and bush gatherables of the world file (the ones players can
  chop or pick), drawn as green cones. Their height comes from the size word of the name (Tiny 5 m
  to Huge 24 m for a tree): the game data read here has no plant size, so these heights are our
  choice. Trees that cannot be chopped are not shown.
- The world loads around the point the camera looks at, so dragging the view also moves the
  loaded area.
- The first load after a start takes several seconds: the site reads the level collision file
  (about 100 MB) once.

### Settings

The folders the site reads (`/settings`), each with what it holds now and who picked it:

- **Captures folder**: the retail recordings for the Captures page, Coverage and Record next.
  Its capture index (`capture-index.tsv` in it or one folder up) turns Coverage on.
- **Retail-bot results folder**: the `retail-bot run --out` folders for the proof column of
  Coverage.

"Pick a folder" opens a folder list on the server. It lists only the allowed folders of
`[folders] roots` in the admin config and the folders below them, never the rest of the disk,
and shows what each folder holds (for example "1,273 recordings, capture index found" or "3
retail-bot runs found"). "Use this folder" is on only for a folder that holds something to use.
The site uses the new folder at once: the captures list is read again, and Coverage reads the
new capture index and runs. No restart.

- The picker is off until `[folders] roots` is set. A pick is kept in the global database
  (`admin_folder`, migration 0015: run `edge-http migrate`); a site without one shows the folders
  but cannot save a pick, and says so. A saved folder is used again at each start when it still
  passes the checks; else the admin config's folder is used.
- Only the game master rank and higher can open the folder list or pick (the rank check of the GM
  routes); every pick, and every refused one, is in the audit log.
- The server checks every path again: a full path with no `.` or `..` part, a folder (not a
  file), its real place (links followed) inside a root, no hidden folder (a name that starts with
  a dot) below the root, and a name that reads as text. A link inside a picked folder that leads
  out of the roots is not followed. Only folder names and counts leave the server, never what a
  file holds; the setting is a folder path and nothing else.
