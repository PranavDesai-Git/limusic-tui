# limusic-tui

Terminal YouTube Music client forked from [SimoHypers/limusic](https://github.com/SimoHypers/limusic), stripped down to only the TUI client (`crates/tui`) plus the `innertube` and `player` crates (no Tauri, WebKitGTK, or V8/BotGuard).

## Requirements

- Rust toolchain (`cargo`, `rustc`)
- `mpv` / `libmpv` (`libmpv.so.2` at runtime and link time)
  - Arch Linux: `sudo pacman -S mpv`
  - Debian / Ubuntu: `sudo apt install libmpv-dev` (or `libmpv2` at runtime)

## Build & Install

```bash
# Build release binary (default workspace member is limusic-tui)
cargo build --release

# Or install directly via cargo
cargo install --path crates/tui
# Or from GitHub:
cargo install --git https://github.com/PranavDesai-Git/limusic-tui
```

Run diagnostics:

```bash
limusic-tui --diag
```

## Authentication (Optional)

`limusic-tui` loads a YouTube Music session in this order (falling back to anonymous):

1. `LIMUSIC_COOKIE` environment variable
2. `~/.config/limusic-tui/cookie.txt`
3. `~/.local/share/com.limusic.desktop/limusic.sqlite` (read-only)

## Keybindings

Press `?` inside the TUI to view all keybindings:

- `1` / `2` / `3`: Library / Search / Queue tabs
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
