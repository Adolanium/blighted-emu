# The launcher: build it and start it

The player launcher is `bins/launcher`. You build it on your own PC from the source code. Its
window is a web page (`bins/launcher/ui`) in a Tauri shell. The Rust part logs in, starts the
game and reads the news. The page only shows what Rust sends and calls Rust for each button. How
the launcher starts the patched game is in [client-patch.md](client-patch.md).

You need these to play:

- Windows 10 or 11, or Linux.
- Steam, with your own copy of New World installed.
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

## Start the game

1. Start Steam and log in. Steam must be online.
2. Start the launcher. In **Options**, **Game** shows `found` or `made at play`. If it does not,
   press **Find Paths**. On Linux, also pick a Proton build.
3. Type the domain of the server and click **Connect**.
4. Press **Log In** or **Make Account**. A server that uses Discord shows **Log In with Discord**.
5. Press **PLAY**. The launcher makes the patched copy of the game by itself and starts it. Your
   `NewWorld.exe` stays as it is.

The launcher keeps its settings in `<user config folder>/blighted-launcher/settings.json`, outside
the source folder, so saved servers and logins stay when you build again.

The launcher may show "Could not check for updates" at the top right. You can ignore it. To get a
newer launcher, get the newer source code and build it again: run `git pull` in the source folder,
or download the ZIP again, then repeat the build step.
