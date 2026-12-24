# DepotPipe

Upload your game builds to Steam. Free and open source, for Linux, Windows and macOS.

[![Watch the DepotPipe trailer (1 minute, with sound)](docs/trailer.jpg)](https://youtu.be/IoRHW54jPcM)

**[Watch the trailer on YouTube](https://youtu.be/IoRHW54jPcM)** (1 minute). Music: "Another August" by [The Cynic Project](https://opengameart.org/content/another-august).

![DepotPipe with a game that has a Windows and a Linux depot](docs/screenshot.png)

**Made by Egora. If DepotPipe saves you time, take a look at my game: [Limbival on Steam](https://store.steampowered.com/app/2780750/Limbival/).**

## Download

Get the newest version from [Releases](https://github.com/EgoraWyn/depotpipe/releases).

| System | File | Status |
|---|---|---|
| Linux (x86-64) | `DepotPipe-linux-x86_64.AppImage` | Tested on Arch-based Linux with KDE |
| Windows (x86-64) | `DepotPipe-windows-x86_64.zip` | **Untested** |
| macOS (Apple silicon and Intel) | `DepotPipe-macos-universal.zip` | **Untested** |

So far I have only tested DepotPipe on Linux. If you try it on Windows or macOS, please [open an issue](https://github.com/EgoraWyn/depotpipe/issues) and say how it went, even if everything worked. It helps a lot.

### The downloads are not signed

Code signing certificates cost money, so Windows and macOS warn you the first time you open DepotPipe.

- **Windows:** in the SmartScreen window, choose **More info**, then **Run anyway**.
- **macOS:** open DepotPipe once and close the warning. Then go to **System Settings > Privacy & Security** and choose **Open Anyway**.

If you would rather not run an unsigned app, you can build it from source.

### Linux

Make the AppImage executable and start it. **Settings > Add to app menu** creates a menu entry, which also gives DepotPipe its taskbar icon.

## What it does

- Installs and updates SteamCMD for you. You do not need the Steamworks SDK.
- Uploads builds from any folder, so nothing has to be copied into `ContentBuilder/content`.
- Keeps a list of your games and depots, and imports your existing `app_<id>.vdf` scripts.
- Checks IDs and folders before it starts, and can run a test build that uploads nothing.
- Shows SteamCMD's output live, highlights errors, and tells you when Steam needs you to confirm a login.
- Skips files you do not want to ship, such as `*.pdb`.
- Works from a terminal too, for scripts and AI agents such as Claude Code.

It is a native app written in Rust with [Slint](https://slint.dev). There is no Electron and no tracking.

## Terminal, scripts and AI agents

From version 0.2.0, DepotPipe also has commands. They use the games you set up in the window, and they need no display.

```
depotpipe list                    # your games and depots
depotpipe check "My Game"         # check the IDs and build folders
depotpipe test "My Game"          # run the whole build, upload nothing
depotpipe upload "My Game" --yes --note "Version 1.2"
depotpipe install                 # install or update SteamCMD
```

Instead of `depotpipe`, write the path to your copy:

| System | Program |
|---|---|
| Linux | `./DepotPipe-linux-x86_64.AppImage` |
| Windows | `depotpipe-cli.exe`, in the same folder as `DepotPipe.exe` |
| macOS | `/Applications/DepotPipe.app/Contents/MacOS/depotpipe` |

- **Log in once first.** Run **Test without uploading** in the window. The commands use the login that SteamCMD remembers. They never ask for your password, and stop with exit code 4 if Steam wants it again.
- **Nothing is uploaded without `--yes`.**
- **A build goes live nowhere** unless you add `--branch <name>`, even if you saved a branch in the window.
- **For scripts,** `--json` prints one JSON object with `ok`, `result` and `message`, and the build ID after an upload. The exit codes are in `depotpipe --help`.

To let an AI agent use it, put something like this in your project's `CLAUDE.md` or `AGENTS.md`:

> To upload a build, use `<path to depotpipe>`. Read its `--help` first. Always run `test` before `upload`, and ask me before you use `--yes`.

## Updates

When it starts, DepotPipe asks GitHub whether there is a newer release. It sends nothing about you or your games, and you can turn it off in **Settings**. If there is one, an **Update** button appears. On Linux (AppImage) and Windows it downloads the new version, checks its checksum and restarts. On macOS it opens the download page.

## Your Steam login

SteamCMD asks for your password and DepotPipe passes your answer to it directly. DepotPipe does not save the password, write it to the log, or put it on a command line. SteamCMD keeps its own login token so you are not asked every time.

Valve recommends uploading with a separate Steam account that only has permission to edit app metadata and publish builds.

## Build from source

You need [Rust](https://rustup.rs) 1.95 or newer.

```
cargo run --release
```

On Linux, SteamCMD also needs 32-bit libraries: `lib32-gcc-libs` on Arch, `lib32gcc-s1` on Debian and Ubuntu, or `glibc.i686` and `libstdc++.i686` on Fedora.

## Where things are stored

| | Settings | SteamCMD and build cache |
|---|---|---|
| Linux | `~/.config/depotpipe` | `~/.local/share/depotpipe` |
| Windows | `%APPDATA%\depotpipe` | `%LOCALAPPDATA%\depotpipe` |
| macOS | `~/Library/Application Support/depotpipe` | the same folder |

## Uninstall

DepotPipe is a single file with no installer, so deleting it leaves its data behind.

1. In **Settings**, choose **Remove SteamCMD**. On Linux, also choose **Remove from app menu** if you added it.
2. Delete the DepotPipe program.
3. Delete the folders in the table above to remove your settings and build cache.

On Linux and macOS, SteamCMD keeps its login and logs in the same place as the Steam app. Do not delete that folder if you use Steam.

## Credits

DepotPipe was inspired by [MacPipeGUI](https://github.com/sakne/MacPipeGUI) by SakneDev, which I used before and took as a reference for how a SteamPipe GUI should work. DepotPipe is written from scratch and does not contain its code. MacPipeGUI is also free and open source, so give it a look.

## License

[GPL-3.0](LICENSE). You can use, change and share DepotPipe. If you distribute a changed version, you must share its source under the same license. This has no effect on the games you upload with it.

DepotPipe is not affiliated with or endorsed by Valve. Steam and Steamworks are trademarks of Valve Corporation.
