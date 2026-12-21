# Blighted client patch (BlightedNewWorld.exe)

This is the procedure that makes our patched client. Keep it current. The stock client cannot
enter the emulator without it.

You make the patched copy yourself, from your own copy of the game, with one command:
`scripts/patch-client.py`. The launcher never makes it. It only checks that the copy is there and
current, and starts it. The steps for players are in [launcher.md](launcher.md).

## What and why

The real New World client trusts only a certificate that is built into `NewWorld.exe`, and we
do not have its private key. So the client refuses the self-signed certificate of the emulator
gateway, and world entry fails with `@mm_csdkerr_transport_security_error`. A config setting
cannot select the no-certificate transport of the client either, because the retail client
reads no external override.

The fix is one small change to the client: it stops the check of the server certificate. Then
its normal `gridmate-udp` DTLS connection accepts the emulator gateway, and the full UDP/DTLS
path stays in use.

We never change the official `NewWorld.exe`. We make a separate patched copy,
`BlightedNewWorld.exe`, next to it:

- Retail play through Steam uses the unchanged `NewWorld.exe`.
- Our launcher runs `BlightedNewWorld.exe` directly. `NewWorldLauncher.exe` starts Easy
  Anti-Cheat, so Easy Anti-Cheat never runs.

The copy has six changes, and on Windows a seventh one. No change alters the file length. The
paks of the game are not changed (see [No pak patch](#no-pak-patch)).

## First change: certificate bypass

The change is in one function, OpenSSL `SSL_CTX_set_verify(ctx, mode, callback)`:

```text
MOV dword ptr [RCX + 0x158], EDX    89 91 58 01 00 00   ; ctx->verify_mode  = mode
MOV qword ptr [RCX + 0x188], R8     4C 89 81 88 01 00 00 ; ctx->verify_callback = callback
RET                                 C3
```

The patch replaces the first instruction (the `verify_mode` write) with six `NOP` bytes:

```text
before:  89 91 58 01 00 00
after:   90 90 90 90 90 90
```

A fresh `SSL_CTX` starts with `verify_mode = 0` (`SSL_VERIFY_NONE`). When the mode is not
written, it stays 0, so the client checks no certificate. With mode 0, OpenSSL never calls the
verify callback, so the callback write can stay. The change is six bytes.

This setter is shared, so after the patch no TLS connection in the client checks the server
certificate. That is acceptable. The control plane (`edge-http`) presents a certificate that
the client already trusts, so a weaker check changes nothing there. On the game-server path,
the weaker check is what we want. The patch weakens only our own client when it connects to
our own server. Use only the official exe on any real or official server.

The build where this was found is Steam build `25810808`, with the patch at file offset
`0x78F0B90`. The reasoning and the reverse-engineering trail are in
[docs/re/2026-09-06-cert-bypass-patch-plan.md](re/2026-09-06-cert-bypass-patch-plan.md).

## Second change: exit to desktop

Without this change, "Exit to desktop" hangs the client. The exit path calls `EndSession` of
the Steam auth manager. That function only stores the quit callback and asks the Omni persona
client to finish later. Our setup has no persona client, so the callback never runs and the
game never quits.

`EndSession` of the Sonic auth manager runs the callback at once. The callback logs
`In callback function for IAuthManager::GetInstance()->EndSession()` and runs the console
command `quit`. The patch points the Steam `EndSession` vtable slot at the Sonic function. This
is one 8-byte pointer in `.rdata`. In build 25810808 it is at file offset `0x844AB78`, and it
changes from `0x145A8D380` to `0x145A8D310`. The Sonic function also writes 1 to the byte at
`this+0x58`. No Steam or base constructor sets that byte, and the write comes after the quit
has started.

The tool finds both functions by byte signatures. The signature of the Steam function has a
wildcard for its call offset. Then the tool finds the single pointer to the Steam function. The
reasoning and the addresses are in
[docs/re/2026-09-10-exit-to-desktop-patch.md](re/2026-09-10-exit-to-desktop-patch.md).

"Exit to main menu" is a different path. This patch does not change it.

## Steam ticket (no change)

The patched copy asks Steam for its login ticket, as retail does. Up to 2026-12-20 the tool had
a third change, "offline Steam ticket", that sent an empty ticket. It was removed so that the
server can read the player's Steam id from the ticket. So Steam must run online with a user
logged in. While Steam is offline, `Game.log` stops at
`[SteamAuth] Getting steam auth session ticket.` and the game stays at "press any button", as
in retail. With Steam online, the ticket comes in about 1 s. The log then goes on with
`OnAuthSessionTicket: Authenticating using steam auth session ticket handle: ...` and
`OnAuthSessionTicket: Calling Auth stack!`.

`GetTicket` of the Steam auth manager (build 25810808: `FUN_145aa0d10`; its handler is
`FUN_145a94820`) does this after the log line:

```text
CMP  dword ptr [RBX+0x2F0], 0           ; an old ticket handle?
...  ISteamUser::CancelAuthTicket(old)  ; vtable +0x88, then clear the old ticket
...  ISteamUser::GetAuthTicketForWebApi(NULL)   ; vtable +0x70
MOV  dword ptr [RBX+0x2F0], EAX         ; the new handle
```

The ticket itself comes later in the Steam callback `GetTicketForWebApiResponse_t` (handle,
result, length, 2,560 ticket bytes). The Steam callback object at manager `+0x1A8` enters the
handler through the thunk at `0x145A9F750` (`ADD RCX,-0x1A8` / `JMP 0x145A94820`). So the
handler gets the manager in `RCX` and the response in `RDX`. The handler ignores a response
whose handle is not the stored one. For a result other than OK, it reports a Steam error. Then
it copies the ticket to `this+0x38C` and its length to `this+0x388`. It makes the ticket text
two times with `FUN_145a882d0` (lower-case hex): with the prefix `steam|` and without it. It logs
`Current ticket handle: %d, ticket: %s, ticketNoPrefix: 0x%s`. In the `nw` backend
(`FUN_145a89f70`) it posts `{"steamAuthTicket":"<hex>","steamAppId":"...","branch":"..."}` to
our `/steam` route.

Our `/steam` route and the login queue (`crates/nw-login/src/game.rs`, `take_steam_ticket`)
check the ticket with Valve's key (`crates/nw-login/src/steam_ticket.rs`). The account keeps the
Steam id of its first good ticket. A ticket with no id (empty, as from a copy made with the old
change, or not signed) never stops the login: that account gets no Steam id.

The game calls `SteamAPI_Init` at start and shows "Steam must be running to play this game."
when that call fails. It also asks Steam for the app ID (`ISteamUtils`, local) for the `/steam`
body.

## Third change: typed chat

The client holds typed chat back until a privacy check answers. The check is the console
variable `javelin.social.enable-vpc-restrictions` (default on). Its answer comes from a
platform service that the emulator setup does not have, so the client never sends a typed line
(live 2026-11-01: no 1291 reached the sim or `social`, while `client-bot chat` worked).

The settings function (build 25810808: `FUN_14616d7b0`) creates each variable as
`LEA RDX,[name]` / `LEA RCX,[RBP+var]` / `CALL` / `MOV R8B,<default>` / `LEA RDX,[RBP+var]`.
The tool finds the one creation whose `LEA RDX` points at the name of the variable and whose
default is 1. It changes the default to 0 (build 25810808: file offset `0x616E0D4`, VA
`0x14616EAD4`). The same change, at another place, turns typed chat on in another build of the
client (Inferred: the same check).

The patch leaves the client's account-age chat restriction on. The server answers it with
`accountInProbation`: an account is in probation while it is younger than `chat_probation_hours`
of `config/world-director.toml`. The default 0 puts no account in probation, so every account can
chat at once.

## Fourth change: Amazon account link

At character select the client opens the "Link Account" pop-up (link the platform account to an
Amazon Games iD, with a QR code). The emulator uses no Amazon account, so the pop-up must not
open.

The landing screen script opens it in one place only (`lyshineui/main menu/landingscreenv2.luac`,
`TryShowAGIDLink`). That function returns at once when
`ConfigProviderEventBus.GetBool("javelin.enable-agid-account-linking")` is false. Then it also
needs the character select screen, no news pop-up, an authorized login and a shadow account
(`GameRequestsBus.GetIsShadowAccount`).

The switch is not the way to turn it off. The account link set-up (build 25810808:
`FUN_145a7fce0`) creates the variable with the default on. Two earlier fixes did not stop the
pop-up:

- The server's remote config named the variable off in the public `ProductId` layer. Live
  2026-11-12: the client fetched that layer (237 bytes, with the key off) at 15:00:56 and still
  opened the pop-up at character select.
- This tool made the variable's default 0 (2026-11-12). Live 2026-11-17: a client with that
  patch still opened the pop-up at its first character select.

Unknown: why neither value reaches the script's `GetBool`.

The shadow account check is the way. The script asks `GameRequestsBus.GetIsShadowAccount`, the
Omni auth backend's vtable slot `0x90` (build 25810808: `FUN_145a8ef00`). It answers 1 when the
Omni session check (`FUN_1479b7820`) returns 0 and the backend's account type (`+0x25C`) is 0.
The backend logs that type as `Shadow` (0) or `Full` (1) (`FUN_145a8d5a0`); it is the AGS account
data of the Omni session (`FUN_1479b6860`, session `+0xB4`). The session comes from Amazon's
token service (`tokenservice.amazongames.com/games/<alias>/tokens`), which neither the hosts file
nor the server answers. So a platform account with no Amazon Games iD gets a valid Shadow session
and the pop-up (Inferred from the code path; the traffic to that host was not captured).

The script also shows the pop-up once per game session only (`hasShownAGIDLinkThisSession`), and
after one is closed it waits `javelin.agid-link-modal-cooldown-secs` times
`javelin.agid-link-modal-cooldown-multiplier` to the power of the times shown. So a client can go
some days with no pop-up and then show it again.

The tool finds the check by its byte signature (`SHADOW_ACCOUNT_CHECK`) and changes its
`MOV AL,1` to `MOV AL,0` (build 25810808: file offset `0x5A8E51B`, VA `0x145A8EF1B`). No account
is a shadow account then, and the pop-up does not open. The only code reference to the check is
its vtable slot; Unknown: which other scripts ask `GetIsShadowAccount`.

## Fifth change: Amazon account link gates

The landing screen script also reads three console variables that the server can reach:
`javelin.enable-agid-account-linking` (a bool that must be true for the pop-up to open),
`javelin.agid-link-modal-cooldown-secs` (the time between shows) and
`javelin.agid-link-modal-button-cooldown` (the cooldown of the Later button). The tool changes
the bool's creation default to 0 and the two cooldown defaults to the largest signed 32-bit
integer (`0x7FFFFFFF` seconds, about 68 years). The pop-up is then off by default and never
leaves its cooldown, also if the shadow account answer of the fourth change does not hold. The
tool finds each site by its variable creation shape (`LEA RDX,[name]` / `LEA RCX,[RBP+var]` /
`CALL` / `MOV R8B,imm8` or `MOV R8D,imm32` / `LEA RDX,[RBP+var]`), with the name's one copy in
`.rdata` as the anchor, as for the typed chat.

## Sixth change: paste filter

A paste (Ctrl+V) into a game text field goes in only when the whole clipboard text matches the
pattern `[a-zA-Z0-9_ .+=()[\]~-]+` (research findings `2026-12-20-paste-filter.md`: the paste
function `FUN_140704c10` tests it with a whole-text match). One comma, quote, `!`, `?`, `:`, `/`
or `@` drops all of the paste. The pattern is a 24-byte string in `.rdata` (build 25810808: file
offset `0x7F1DFD8`). The tool writes `[^\x00-\x1f\x7f]+` there (any text without control
characters) and fills the rest of the 24 bytes with NUL. The site is the pattern's one copy, with
a NUL on each side. The pattern is compiled with the ECMAScript grammar flag (Inferred: flag 1),
which reads the `\x` escapes. If the client cannot compile the new pattern, its paste stays off,
as before the change (Inferred: the paste function checks the compiled pattern first). The
server's own checks of chat text and commands stay as they are. Retail has no such change.

## No pak patch

Older launchers and tools also made `assets/DataStrm-part3.blighted.pak`, a copy of
`DataStrm-part3.pak` in which the two account link functions of the landing screen script
(`lyshineui/main menu/landingscreenv2.luac`) did nothing. The game never used that script. In build
25810808 (Observed in the client's code):

- The client opens `@assets@/*.pak` in one call. That call (`FUN_1470d6180`) makes the names lower
  case, sorts them by their bytes, and adds each pak to the end of its list (`FUN_1470d5950`).
- A file lookup (`FUN_1470b6c50`, `FUN_1470b6da0`, `FUN_1470ba670`) goes through that list from the
  last pak to the first and takes the first hit.
- `datastrm-part3.blighted.pak` sorts before `datastrm-part3.pak`, so the official pak is later in
  the list and its script wins. No other pak holds the script.

So the fourth and fifth changes alone keep the pop-up closed. The tool deletes the old pak copy
(about 1 GB) and the old marker files. It keeps the old backup `DataStrm-part3.pak.orig` and tells
you that you can delete it.

## Seventh change: AWS proxy (Windows)

This change is for Windows only, and the tool adds it there by itself. Windows has no `bwrap`
sandbox to give the game process a private hosts file and trust file.

A Linux copy must not have it, and the launcher refuses one that has. Wine's WinHTTP cannot use the proxy: every call fails at once with error
12007 (name not resolved), and the news client then falls back to Amazon's own bucket
`ags-nw-cms.s3.us-west-2.amazonaws.com` (seen live 2026-11-11 in a WinHTTP trace of the game).
The AWS SDK writes the proxy as `http://127.0.0.1:47443`; Windows reads that, and Wine most
likely takes `http` as the proxy's host name (Inferred from the error, not read in Wine's code).

The game has four AWS SDK clients that call fixed Amazon names with certificate checks on:
remote-config (S3), analytics (Kinesis), analytics credentials (STS) and the news client (the
message of the day, the news stories, the menu tiles and their images;
`docs/re/2026-11-02-cms-news-hosts.md`). A fifth one, the region pinger, calls
`dynamodb.<region>.amazonaws.com` over plain HTTP (`docs/re/2026-11-02-region-ping.md`). Each one
builds an
`Aws::Client::ClientConfiguration` (constructor `FUN_147467a40`) and uses the WinHTTP client
(`FUN_147491570`). The factory `FUN_146b73730` picks WinINet only when the configuration byte
`+0x220` is `2`, and the constructor sets it to `0`. The patch sends all five clients through the loopback proxy of the launcher
(`docs/re/2026-09-20-windows-launcher-network.md`).

After the constructor call of each builder, the fresh config is in `RAX`. The patch replaces the
next `NOP` and the instruction after it with a jump to a code cave, and fills the bytes that
are left with `NOP`. The caves are in the first run of at least 256 INT3 padding bytes in a code
section, one 0x50-byte slot for each builder. The cave sets these fields through `RAX`:

```text
proxyHost  +0xA0  = "127.0.0.1"   (MSVC std::string: inline buffer, size 9 at +0xB0)
proxyPort  +0xC0  = 47443         (AWS_PROXY_PORT; bins/launcher/src/aws_proxy.rs uses the same)
verifySSL  +0x1B8 = 0
```

Then the cave runs the instruction that the jump replaced and jumps back. The remote-config
builder also writes `verifySSL = 1` itself a little later (`MOV byte ptr [RSP+0x208],1`). The
patch changes that immediate to `0` too.

The five builders are `FUN_140853a80` (S3), `FUN_1461c3cc0` (Kinesis), `FUN_1461c5220` (STS),
`FUN_1430089b0` (news) and `FUN_146402310` (region ping). The tool finds each one by the bytes
around its constructor call. For the region ping, the cave replays two short instructions. A build change that
keeps that shape still matches. When a build change breaks the shape, the tool stops and does
not patch the wrong place.

With `verifySSL` off, the WinHTTP request sets `WINHTTP_OPTION_SECURITY_FLAGS` to `0x1100`
(ignore an unknown CA and a CN mismatch; the date check stays on). So the weaker check reaches
only the launcher on loopback. The launcher proxy keeps the real check. It opens its own TLS to
the server and pins the mirror certificate of the server (`bins/launcher/src/aws_proxy.rs`,
the same rule as `check_mirror`). It accepts a `CONNECT` only for the mirror host kinds
(`is_aws_mirror_host`). The region pinger uses plain HTTP, so WinHTTP sends it to the proxy as
`GET http://<host>/ping`. The proxy accepts that only for a DynamoDB host and passes it unchanged
to the ping port of the server (`public_ping_port` in `config/edge.toml`, default 80). The
tunnels go to the HTTPS port of the launcher API (the port typed after the server domain,
default 443).

`--aws-proxy` and `--no-aws-proxy` choose the change by hand, for example to make the Windows copy
on a Linux PC. Give the same flag with `--verify`.

The reasoning, the options and the safety analysis are in
[docs/re/2026-09-20-windows-launcher-network.md](re/2026-09-20-windows-launcher-network.md).

## Own-movement correction limits

The client predicts its own movement and corrects it toward the own place the server sends. A
place correction blends the gap in step by step, or past the full-correction distance takes it
at once (`FUN_144870090`); it plays no input again. The input replay (a cast, a sheathe, an open
loot window or the idle pose starting over) comes from another check: a slayer layer of the own
state that differs from the client's own (`FUN_1421ae2c0`). The retail limits are 0.01 m while
the player moves and 0.3 m over the ground at rest; retail's server and client agree to the
centimetre. The server keeps the limits and the client's rule in `nw_messages::correction`
(`CorrectionLimits::RETAIL`, `CorrectionLimits::corrects`); its `player pull` log line uses
them.

The tool leaves these limits as they are. The server must come within them; a gap past them is
a pull to fix in the server's movement, not a limit to raise.

History:

- A version of September 2026 raised the correction threshold and the full correction distance
  to 100,000 m (the client never took the server's place); that change was removed on
  2026-09-28.
- On 2026-12-01 the tool raised the correction threshold and the idle horizontal threshold to
  0.5 m, to stop the cast, sheathe and idle pose restarts. A live play with that copy the same
  day showed the restarts went on: they come from the layer check, not the place limit. The
  change was removed on 2026-12-09. Live traces from 2026-12-01 to 2026-12-09 come from a client
  with these 0.5 m limits: they are patched client traces, and a gap under 0.5 m in them gave no
  correction.

These are the eight correction variables of the client. The game settings
constructor writes their defaults (build 25810808: `MOV dword ptr [RDI + field], imm32` at
`0x140FEC21A`), and `FUN_141031800` registers them:

| Field | Variable (`g_localPlayer_...`) | Default |
|---|---|---|
| `0x2F0` | `CorrectionThreshold` | 0.01 m |
| `0x2F4` | `IdleVerticalCorrectionThreshold` | 0.5 m |
| `0x2F8` | `IdleHorizontalCorrectionThreshold` | 0.3 m |
| `0x2FC` | `AddedErrorDistancePerMissedServerState` | 0.4 m |
| `0x300` | `AddedErrorDistanceMaxMissedServerStates` | 5 |
| `0x304` | `ErrorDistanceForFullCorrection` | 1.0 m |
| `0x308` | `FailedCorrectionsBeforeSnap` | 4 |
| `0x30C` | `RequiredPhysicalCorrectionFraction` | 0.5 |

The help texts of the variables say this: no correction is applied while the total correction
is less than `CorrectionThreshold`, and past `ErrorDistanceForFullCorrection` a full correction
(likely a snap) happens.

## How to make the patched copy

The tool needs Python 3 and nothing else. Close the game first. Run the tool in the folder with the
source code. On Linux:

```bash
python3 scripts/patch-client.py
```

On Windows:

```powershell
py scripts\patch-client.py
```

It finds the game in your Steam libraries. When it does not, give it the game folder (or its
`Bin64` folder) in quotes:

```bash
python3 scripts/patch-client.py "/path/to/SteamLibrary/steamapps/common/New World"
```

It first compares the SHA-256 of `NewWorld.exe` with build `25810808` and refuses any other build.
Then it writes these files in `Bin64`:

- `BlightedNewWorld.exe`, the patched copy. The tool reads it back and compares it.
- `BlightedNewWorld.patch.json`, the record that the launcher checks.
- `NewWorld.exe.orig`, a backup of the official exe, only when there is none yet.

It never changes `NewWorld.exe`. The last line is `Done.` with what to do next, or `error:` with the
reason.

To check the copy, or to delete it:

```bash
python3 scripts/patch-client.py --verify
python3 scripts/patch-client.py --revert
```

`--verify` writes nothing. `--revert` deletes the copy, its record and the files of older tools.

## After a game update

When Steam updates New World, it replaces `NewWorld.exe`, and the launcher shows `game updated`. Run
the tool again.

When the tool says that your `NewWorld.exe` is not the one of build `25810808`, the emulator does
not support the new build yet. Get the newest source code, build the launcher again and run the
tool again.

For developers: `--any-build` skips the build check. The tool finds each place by byte signatures,
not by fixed addresses, so it can work on a new build. If an update changed a function so that its
signature is gone, the tool stops with an error and does not patch the wrong place. Then find the
signature again (below). The tool does not refresh `NewWorld.exe.orig`, so after an update the
backup holds the old exe. The tool always reads `NewWorld.exe`, not the backup.

## Finding a signature again after a build change

The tool stops with `<name> signature not found; the client build may have changed` or
`<name> signature found more than once; aborting`. For the certificate bypass, the name is
`certificate-verify`. Find the function again with Ghidra (use `MAXMEM=24G` and
`-max-cpu 28`):

1. Find `SSL_CTX_set_verify`. It is a two-line function that writes its second argument to
   `ctx+0x158` and its third argument to `ctx+0x188`, then returns. (In build 25810808 it is
   `FUN_1478f1590`.)
2. Make sure that it is on the game path by its caller: the gridmate DTLS context builder that
   sets the cipher string `ECDHE-RSA-AES256-GCM-SHA384` (build 25810808: `FUN_145dcf890`).
3. Read the bytes of the `verify_mode` write (the `MOV [ctx+0x158], mode` instruction) and the
   two instructions after it. Update `SIGNATURE` and `VERIFY_MODE_WRITE` in
   `scripts/patch-client.py`.

If the struct offsets `0x158` and `0x188` change, update them in the signature too.

For the exit patch, find the two `EndSession` functions again. The Steam auth manager vtable is
the one that its constructor stores (build 25810808: `FUN_145a80510` stores `0x14844BA48`),
slot `+0x130`. In the Sonic vtable, slot `+0x130` is the function that calls the callback
first. Update `SONIC_END_SESSION` and `STEAM_END_SESSION` in `scripts/patch-client.py`.

For the typed chat patch, find the settings function that creates
`javelin.social.enable-vpc-restrictions` (build 25810808: `FUN_14616d7b0`). If the shape of a
variable creation changed, update `VARIABLE_CREATION` in `scripts/patch-client.py`.

For the account link patch, find the Omni auth backend's shadow account check again: the
function whose only work is the Omni session check, then `CMP [RBX+<account type>],EAX` and
`MOV AL,1` (build 25810808: `FUN_145a8ef00`, the 0x90 slot of the backend vtable at
`0x14844be00`; the account type is the field that `FUN_145a8d5a0` writes after its log line
`Get ags account type result: %s`). If its shape changed, update `SHADOW_ACCOUNT_CHECK` in
`scripts/patch-client.py`.

For the AWS proxy patch, find the `ClientConfiguration` constructor again (`FUN_147467a40`: it
writes the two 5,000 ms timeouts and `verifySSL = 1` into a fresh object). Also find the three
builders that call it with the S3, Kinesis and STS regions, the news fetch that logs
`Loading CMS HTTP Request URL: %s`, and the region pinger's builder (called by the set-up that
names `AwsRegionPinger`). Update `CONFIG_CONSTRUCTOR`, the five `AWS_CONFIG_SITES` and
`S3_VERIFY_SSL_WRITE` in `scripts/patch-client.py`. If the struct
offsets change, read them from the WinHTTP client `FUN_147491570` (it reads `proxyHost +0xA0`
and `proxyPort +0xC0`). Then update `CONFIG_PROXY_HOST`, `CONFIG_PROXY_HOST_SIZE`,
`CONFIG_PROXY_PORT` and `CONFIG_VERIFY_SSL`.

## Launching the patched client (no EAC)

The project `launcher` runs the patched exe directly under Proton. Set the paths in the Options
section of the launcher. The launcher saves them with its other settings in
`<user config folder>/blighted-launcher/settings.json` (`$XDG_CONFIG_HOME` or `~/.config` on
Linux, `%APPDATA%` on Windows). The Settings section shows the exact file.

| Option | What it is | Linux | Windows |
|---|---|---|---|
| Game | `<Bin64>/BlightedNewWorld.exe` | yes | yes |
| Proton | `<Proton build>/proton`; pick a found build from the list | yes | no |
| Prefix | the launcher's own Proton prefix; empty uses `<settings folder>/prefix` | yes | no |
| Steam | the Steam install folder | yes | no |
| Override | an absolute override-config file (`-OverrideConfigPath`); optional | yes | yes |
| Proton switches | `PROTON_LOG`, `PROTON_USE_WINED3D`, `PROTON_NO_ESYNC`, `PROTON_NO_FSYNC`, `PROTON_ENABLE_NVAPI` | yes | no |
| Extra environment | `NAME=value` lines for the game process; `#` starts a comment | yes | yes |

At start, the launcher finds the Steam install, its libraries
(`steamapps/libraryfolders.vdf`), the game in `steamapps/common/New World/Bin64`, and the
Proton builds in `compatibilitytools.d` and `steamapps/common`. It fills an empty Game or Steam
option from what it finds. The Find paths button scans again. The Game path is always
`<Bin64>/BlightedNewWorld.exe`: of the first library that has the game and the patched copy, else
of the first library that has the game. So a first install gets its Game path before the copy
exists. `scripts/patch-client.py` picks the same library.

Each path shows a state word: `found`, `missing` or `not set`. The prefix shows `default`,
`found`, `new` or `retail`. Game shows the state of the patch:

| Word | What it means | What to do |
|---|---|---|
| `patched` | the copy is current | play |
| `checked at play` | a file has a new time; PLAY reads the file and decides | play |
| `not patched` | there is no patched copy | run the tool |
| `patch unknown` | the copy has no record: an older launcher or tool made it | run the tool |
| `patch too old` | an older version of the tool made the copy | run the tool |
| `game updated` | `NewWorld.exe` changed after the copy was made | run the tool |
| `copy changed` | the copy changed after the tool made it | run the tool |
| `patched for another system` | a Windows copy without the AWS proxy change, or a Linux copy with it | run the tool |
| `launcher too old` | a newer version of the tool made the copy | build the launcher again |
| `game missing` | there is no `NewWorld.exe` in the folder | install the game, press Find Paths |
| `wrong file` | the path does not end in `BlightedNewWorld.exe` | press Find Paths, or type the path |

PLAY starts the game only when the copy is current. Otherwise the launcher says what is wrong and
shows the command to run, with your folder in it.

### How the launcher checks the copy

The tool writes a record next to the copy, `<Bin64>/BlightedNewWorld.patch.json`. It holds the
revision of the change set (`patch_revision`), if the AWS proxy change is in (`aws_proxy`), and the
size, time and SHA-256 of `NewWorld.exe` and of the copy. The launcher
(`bins/launcher/src/patch_check.rs`) reads it and compares it with the files. A size that differs
is a changed file. It reads a whole file for its SHA-256 only when the size is the same and the
time is not, and only when you press PLAY. It writes nothing in the game folder.

When you add, remove or change a patch, raise `PATCH_REVISION` in `scripts/patch-client.py` and in
`patch_check.rs` together. Every older copy is then refused until its player runs the tool again. A
launcher test compares the two files.

The older environment variables still fill an option that is empty: `NW_LAUNCHER_GAME_EXE`,
`NW_LAUNCHER_PROTON`, `NW_LAUNCHER_STEAM_COMPAT_DATA`, `NW_LAUNCHER_STEAM_CLIENT_INSTALL` and
`NW_LAUNCHER_OVERRIDE_CONFIG`.

The prefix must be the launcher's own folder. The launcher refuses the retail prefix of Steam
(`<SteamLibrary>/steamapps/compatdata/1063730`), so retail play through Steam keeps its prefix
unchanged. Proton makes a new prefix in an empty folder on the first start. Extra variables
cannot replace the Steam variables that the launcher sets.

The launcher logs in as usual and starts `BlightedNewWorld.exe` through Proton inside `bwrap`.
It skips `NewWorldLauncher.exe`, and so it skips Easy Anti-Cheat. `bwrap` binds two private
files for the game process only. One is a hosts file that sends the `[aws_mirror]` names of the
server (remote-config bucket, Kinesis, STS, the region ping host and the two news hosts) to the
server. The other is a trust file with the
mirror certificate of the server added (`docs/re/2026-09-18-remote-config-layers.md`). Without
the Game, Proton and Steam options, the launcher does not start the game. The Steam launch path
ran the stock client in the retail prefix, where it called the remote-config, analytics and STS
hosts of Amazon.

Steam must run online with a user logged in: the game asks Steam for its login ticket (see
[Steam ticket](#steam-ticket-no-change)). While Steam is offline, the game stays at "press any
button".

## Servers on other ports

`config/edge.toml` sets the ports that players reach the server on: `public_https_port` (default
443) and `public_ping_port` (default 80). The listeners (`https_listen`, `ping_listen`) can use
other ports than these when a router or proxy forwards the public ports to them.

When `public_https_port` is not 443:

1. Players type the port after the domain in the launcher, for example `example.org:8443`.
2. The server puts the port in its links to `login.<domain>` and `game.<domain>` (the
   `-ChannelService` argument, the channel document, the remote-config service endpoints and the
   Discord callback). For Discord login, register the callback with the port in the Discord
   Developer Portal.
3. The Amazon names of the game still need port 443 (and the region ping port 80) on the server's
   address, because a Linux client reaches them through the private hosts file, which cannot
   change a port. When another program owns ports 443 and 80 there (for example a web proxy in
   front of a website), it must pass these six names to `edge-http`: TLS on 443 for
   `ags-javelin-remote-config.s3.amazonaws.com`, `kinesis.us-east-1.amazonaws.com`,
   `sts.us-east-1.amazonaws.com`, `d1hkbwzm1bktgo.cloudfront.net` and
   `client.content-service.amazongames.com` with the mirror certificate (`[aws_mirror]`), and
   plain HTTP on 80 for `dynamodb.us-east-1.amazonaws.com`. Keep the `Host` header. Windows
   clients use the launcher's loopback proxy instead, which sends these names to the public port.

When `public_ping_port` is not 80, the launcher's proxy sends the region ping to it.

The launcher runs the loopback proxy on Windows and on Linux, but only a Windows client can use
it (seventh change). A Linux client uses the private hosts file, which leads to ports 443 and 80
only, so point 3 above is needed for Linux players.

Unknown: the game client reads a link with a port (`game.example.org:8443/s/<session>`). The
client already takes a port in `-GatewayAddr`, so it probably does. It is not live-checked yet.

## Launching the patched client on Windows

Windows has no `bwrap`, so the private hosts file and trust file are not used. Instead, the
client has the AWS proxy change (above), and the launcher runs a loopback proxy on
`127.0.0.1:47443` (`bins/launcher/src/aws_proxy.rs`). The patched client sends the calls of its
five AWS SDK clients there. The proxy checks the mirror certificate of the server and relays the calls to the
server.

The launcher starts the patched exe directly (no Proton, no `bwrap`). It needs only the Game
option: the path of `<Bin64>\BlightedNewWorld.exe`. The launcher finds it in the Steam
libraries, also before the copy exists (from the `NewWorld.exe` next to it).
It looks for the Steam install in the folder Steam wrote in the registry
(`HKEY_CURRENT_USER\Software\Valve\Steam` `SteamPath`, then
`HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Valve\Steam` `InstallPath`), then in
`%ProgramFiles(x86)%\Steam`. Windows does not show the Proton options.

Steam must run online with a user logged in, as on Linux (see [Steam ticket](#steam-ticket-no-change)).
The launcher sets `SteamAppId` and `SteamGameId` to `1063730` for the game
process. It refuses any exe whose file name is not `BlightedNewWorld.exe`, so it never starts
the retail client.

### Windows live test

You need a Windows PC with Steam and New World installed, and the project launcher built
(see [launcher.md](launcher.md), which makes `BlightedLauncher.exe`).

1. In the folder with the source code, make the patched copy, then check it:

   ```bat
   py scripts\patch-client.py
   py scripts\patch-client.py --verify
   ```

   Expect `Done.` at the end of both. The tool must find the game folder by itself and must list
   the proxy changes (`remote-config proxy` and the others).
2. Start Steam and log in.
3. Start `BlightedLauncher.exe`. In Options, make sure that Game shows `patched` for
   `<Bin64>\BlightedNewWorld.exe`. If the path is wrong, type it or press Find paths.
4. Log in to the community server in the launcher and press play.
5. Pass: the game gets to character select with the remote-config layers of the server (the
   same client-read values as on Linux: UI flags and feature toggles). Make sure that the
   launcher has the proxy port `47443` open (`netstat -ano | findstr 47443` shows it listening
   on `127.0.0.1`).
6. Fail:
   - The game asks the real Amazon bucket (the config layers are missing). The proxy did not
     start, or the copy does not have the proxy change. Run the tool with `--verify` and make sure
     that port `47443` is listening.
   - The game stays at "press any button", and `Game.log` stops at
     `Getting steam auth session ticket.`. Steam is offline: put Steam online and press play
     again.
   - The game cannot connect at all. Steam is not running, or the server address or the mirror
     certificate is wrong. The launcher refuses a mirror that is not exactly one certificate,
     that is a CA, that is not valid now for each mirror name, or that has a name that is not
     a remote-config, Kinesis, STS, region ping, news or news image host.
   - A TLS error toward the proxy. The proxy change did not clear `verifySSL`. Run the tool, then
     run it with `--verify`.
   - The retail `NewWorld.exe` starts, or anti-cheat runs. The Game option does not point at
     `BlightedNewWorld.exe`.

## Files

- `scripts/patch-client.py`: makes, checks and reverts the patched copy.
- `scripts/patch-client.test.sh`: tests the tool on a synthetic exe (`just test-scripts`).
- `bins/launcher/src/patch_check.rs`: compares the copy with its record before the launcher starts
  it.
- `bins/launcher/src/aws_proxy.rs`: the loopback proxy that the Windows client uses.
- `bins/launcher/testdata/proxy-tls.crt` and `proxy-tls-key.pem`: the proxy's own
  certificate toward the game (the patched client does not check it).
- `bins/launcher/testdata/proxy-mirror.crt` and `proxy-mirror-key.pem`: a stand-in mirror
  certificate of the server for the proxy tests.
- `<Bin64>/NewWorld.exe`: the official client, never changed.
- `<Bin64>/NewWorld.exe.orig`: the one-time backup of the official client.
- `<Bin64>/BlightedNewWorld.exe`: the patched client that our launcher runs.
- `<Bin64>/BlightedNewWorld.patch.json`: the record of the patched client.
