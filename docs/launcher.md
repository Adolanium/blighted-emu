# The launcher: build it, patch your game, play

The player launcher is `bins/launcher`. You build it on your own PC from the source code. Its
window is a web page (`bins/launcher/ui`) in a Tauri shell. The Rust part logs in, starts the
game and reads the news. The page only shows what Rust sends and calls Rust for each button. How
the launcher starts the patched game is in [client-patch.md](client-patch.md).

You need these to play:

- Windows 10 or 11, or Linux.
- Steam, with your own copy of New World installed.
- Python 3, for the script that patches your copy of the game.
- The domain name of the server you want to join.
- A network connection for the build. It downloads Rust and the libraries of the launcher.

The first build takes a while, because your PC compiles everything from the start.

## Build it on Windows

Do these steps in order.

1. Get the source code. Use one of these two ways:
   - Without Git: open <https://github.com/BlightedEmu/blighted-emu> in your browser. Click the
     green **Code** button, then **Download ZIP**. Right-click the ZIP file and choose **Extract
     All**.
   - With Git: install [Git for Windows](https://git-scm.com/download/win), then run
     `git clone https://github.com/BlightedEmu/blighted-emu.git`.
2. Install the [Microsoft C++ Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/).
   In the installer, tick **Desktop development with C++**, then click **Install**.
3. Install Rust: open <https://rustup.rs>, download `rustup-init.exe`, run it and keep the
   default choices.
4. Open the folder with the source code in File Explorer. It is the folder that holds
   `Cargo.toml`. Click the address bar, type `powershell` and press Enter. A new window opens in
   that folder.
5. Install the build tool of the launcher. Rust downloads the right version of itself first,
   which the file `rust-toolchain.toml` names.

   ```powershell
   cargo install tauri-cli --version 2.12.4 --locked
   ```

6. Build the launcher:

   ```powershell
   cd bins\launcher
   cargo tauri build --no-bundle
   ```

The launcher is now `target\release\BlightedLauncher.exe`, in the folder with the source code.
Double-click it to start. You can copy that one file anywhere you like.

Windows 10 and 11 already have the web view that the launcher needs (WebView2).

## Build it on Linux

Do these steps in order.

1. Install the packages. They include the C compiler, the web view and `bwrap`, which the
   launcher uses to start the game.

   Debian, Ubuntu (22.04 or newer) and distributions based on them:

   ```bash
   sudo apt update && sudo apt install build-essential curl wget file git bubblewrap libwebkit2gtk-4.1-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev
   ```

   Fedora:

   ```bash
   sudo dnf install webkit2gtk4.1-devel openssl-devel curl wget file git bubblewrap libappindicator-gtk3-devel librsvg2-devel libxdo-devel && sudo dnf group install c-development
   ```

   Arch:

   ```bash
   sudo pacman -S --needed webkit2gtk-4.1 base-devel curl wget file git bubblewrap openssl libappindicator-gtk3 librsvg xdotool
   ```

2. Install Rust, then open a new terminal:

   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

3. Get the source code and go into its folder:

   ```bash
   git clone https://github.com/BlightedEmu/blighted-emu.git
   ```

   ```bash
   cd blighted-emu
   ```

   Without Git, open <https://github.com/BlightedEmu/blighted-emu>, click **Code**, then
   **Download ZIP**. Extract the ZIP file and open a terminal in the folder that holds
   `Cargo.toml`.

4. Install the build tool of the launcher. Rust downloads the right version of itself first,
   which the file `rust-toolchain.toml` names.

   ```bash
   cargo install tauri-cli --version 2.12.4 --locked
   ```

5. Build the launcher:

   ```bash
   cd bins/launcher && cargo tauri build --no-bundle
   ```

The launcher is now `target/release/BlightedLauncher`, in the folder with the source code. Start
it from that folder:

```bash
./target/release/BlightedLauncher
```

(If your terminal is still in `bins/launcher`, run `cd ../..` first.)

To start the game, Linux also needs a Proton build from Steam. The launcher finds it.

## Patch your game

The game that Steam installs cannot join these servers. You make a patched copy of it with a Python
script from the source code. The launcher does not do this for you. Your `NewWorld.exe` stays as it
is, so you can still play the retail game. What the script changes is in
[client-patch.md](client-patch.md).

Close the game, then do these steps.

On Windows:

1. Install Python 3: open <https://www.python.org/downloads/>, download the Windows installer and
   run it.
2. Open the folder with the source code in File Explorer. Click the address bar, type `powershell`
   and press Enter.
3. Run the script:

   ```powershell
   py scripts\patch-client.py
   ```

On Linux:

1. Open a terminal in the folder with the source code. Most distributions already have Python 3.
2. Run the script:

   ```bash
   python3 scripts/patch-client.py
   ```

The script finds the game in your Steam libraries. It needs a few seconds and ends with `Done.`, or
with `error:` and the reason. If it does not find the game, open the properties of New World in
Steam, then **Installed Files**, then **Browse**. Put the path of that folder in quotes after the
command:

```bash
python3 scripts/patch-client.py "/path/to/SteamLibrary/steamapps/common/New World"
```

Run the script again each time:

- Steam updated or repaired the game.
- The launcher says that the game is not patched, or that the patched copy is old or changed. The
  message shows the command.

When a game update brings a build that the emulator does not support yet, the script says so and
changes nothing. Get the newest source code (see [Update](#update)) and try again.

## Start the game

1. Start Steam and log in. Steam must be online.
2. Start the launcher. In **Options**, **Game** shows `patched`. If the path is empty or wrong,
   press **Find Paths**. If it shows another word, see the table in
   [client-patch.md](client-patch.md#launching-the-patched-client-no-eac). On Linux, also pick a
   Proton build.
3. Type the domain of the server and click **Connect**.
4. Press **Log In** or **Make Account**. A server that uses Discord shows **Log In with Discord**.
5. If the server has more than one copy of the open world, the launcher shows a **Layer** list. Each
   layer has its own players; your character, group and company are the same on all. The list shows
   how fast your connection to each layer is and how many players it has. **Automatic** lets the
   server pick: your group or friends first, then the fastest. In the game, type `!layer` in chat to
   see the layers and `!layer 2` to move to layer 2.
6. Press **PLAY**. The launcher checks the patched copy and starts it. If the copy is missing or
   old, the launcher does not start the game and tells you what to run.

The launcher keeps its settings in `<user config folder>/blighted-launcher/settings.json`, outside
the source folder, so saved servers and logins stay when you build again.

## Update

Get the newer source code: run `git pull` in the source folder, or download the ZIP again. Then
repeat the build step, and run the patch script again.

The launcher may show "Could not check for updates" at the top right. You can ignore it.
