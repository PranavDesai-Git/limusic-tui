# limusic-tui

Terminal YouTube Music client forked from [SimoHypers/limusic](https://github.com/SimoHypers/limusic), stripped down to only the TUI client (`crates/tui`) plus the `innertube` and `player` crates (no Tauri, WebKitGTK, or V8/BotGuard).

## Requirements

- Prebuilt GitHub Releases bundle everything needed on Windows (`limusic-tui.exe` + `libmpv-2.dll`), while Linux and macOS require `libmpv`:
  - Arch Linux: `sudo pacman -S mpv`
  - Debian / Ubuntu: `sudo apt install libmpv-dev` (or `libmpv2` at runtime)
  - macOS: `brew install mpv`
- Building from source also requires the Rust toolchain (`cargo`, `rustc`) — on Windows, generate `mpv.lib` from `libmpv-2.dll` and pass `RUSTFLAGS="-L native=<dir>"` with `libmpv-2.dll` next to `limusic-tui.exe`.

## Build & Install

```bash
# Build release binary (default workspace member is limusic-tui)
cargo build --release

# Or install directly via cargo
cargo install --path crates/tui
# Or from GitHub:
cargo install --git https://github.com/PranavDesai-Git/limusic-tui
```

Run diagnostics or update:

```bash
limusic-tui --diag
limusic-tui --update   # check & install latest release or master commit
limusic-tui --version
```

`limusic-tui` automatically checks for updates in the background on every launch:

- When a newer GitHub Release binary is published and the executable path is writable, it downloads, verifies SHA-256, and stages the update automatically (press `U` in the TUI to restart into it).
- Otherwise it notifies you in the top/status bar so you can update with `U` or `limusic-tui --update`.
- To disable background update checks, pass `--no-auto-update` or set `{"auto_update": false}` in `~/.config/limusic-tui/config.json`.

## Authentication (Optional)

`limusic-tui` loads a YouTube Music session in this order (falling back to anonymous):

1. `LIMUSIC_COOKIE` environment variable
2. `~/.config/limusic-tui/cookie.txt`
3. `~/.local/share/com.limusic.desktop/limusic.sqlite` (read-only)

## Keybindings

Press `?` inside the TUI to view all keybindings:

- `1` / `2` / `3` / `4` (`L`): Library / Search / Queue / Lyrics tabs
- `v`: Toggle the vibing ASCII kitty panel on the right
- `,` / `.`: Nudge lyrics sync `-0.25s` / `+0.25s`
- `U`: Check / install update (or restart after auto-update)
- `/`: Focus search bar
- `j` / `k` or arrows, `g` / `G`, `Ctrl-d` / `Ctrl-u`: Navigate
- `h` / `l` / `Tab`: Switch Library pane
- `Enter`: Play song or open album / artist / playlist
- `Space`: Play / Pause
- `n` / `N` (or `>` / `<`): Next / Previous track
- `[` / `]` (or Left / Right): Seek -5s / +5s
- `-` / `+`: Volume -5% / +5%
- `s` / `r` / `x`: Toggle Shuffle / Repeat / Autoplay radio
- `a` / `A` / `P` / `R`: Append / Play next / Add to playlist / Start radio
- `q`: Quit

## License

GPL-3.0-or-later (see [LICENSE](LICENSE)).
