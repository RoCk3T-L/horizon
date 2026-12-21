# Horizon

**English** | [简体中文](README.zh-CN.md)

Vehicle tuning menu for GTA VI, shipped as a standalone ASI plugin.

Press **F4** in game to open the tuning screen and adjust the car you are driving — power, top speed, handling, stance and engine sound — live, with tunes saved per car model. The key is configurable: set `LARP_MENU_KEY` to use another one.

> **Supported build**: GTA VI 1.0.2.1 (Xbox Series X|S).
> Every native the menu calls is located by its offset in that build and verified before use; other builds will not work.

## Features

| Item | Description |
|---|---|
| Engine power | Horsepower or a multiplier |
| Top speed | Raise the speed cap |
| Cam (idle lope) | Cam profile and idle lope |
| Engine sound | Swap in another car's engine sound, or keep your own |
| Car volume | Loudness of the car |
| Handling | Handling feel |
| Wheels | Rims and wheels |
| Stance | Ride height and stance |
| Saved tunes | Kept per car model: a change is written to disk and restored when you get into that car again |
| Reset to stock | Restore the stock setup in one step |

## Install

1. The game needs an environment that loads `.asi` files (an ASI loader, or the layer's `mods` folder).
2. Put `Horizon.asi` into that `mods` folder.
3. Launch the game, get into a vehicle, press **F4**.

The plugin does not need the host layer itself: the game image, input and overlay are all handled in-process.

## Using it with VODKA

[VODKA](https://github.com/skuza-oss/vodka) is the compatibility layer that runs the Xbox Series build on Windows, and Horizon is built to live in its `mods` folder.

1. Install VODKA and finish its first-run setup in the launcher.
2. Open **Mods → Folders → Open folder**. This opens the `mods` folder beside `vodka.exe`.
3. Copy `Horizon.asi` into that folder.
4. Go back to the launcher, refresh the list and switch Horizon on.
5. Close the game if it is running — the next launch uses the enabled files.
6. Start the game, get into a vehicle and press **F4**.

No separate ASI loader is needed: VODKA's native mod loader maps the file. Horizon also runs under any other ASI loader, with or without VODKA.

### Paths and switches under VODKA

| Item | Location / value |
|---|---|
| Mods folder | `mods` beside `vodka.exe` (the extra folder named by `LARP_MODS_DIR` is searched first) |
| Saved tunes | `<LARP_DATA_DIR>\horizon\tunes.txt`; VODKA defaults that to `%LOCALAPPDATA%\larp\data` (or `data` beside `vodka.exe` in a portable install). Without the variable: `%LOCALAPPDATA%\horizon\tunes.txt` |
| Log | `horizon-asi.log` beside the game executable, else `%LOCALAPPDATA%\horizon\horizon-asi.log` |
| `LARP_VEH_MENU=0` | Turns the Horizon menu off |
| `LARP_NO_MODS=1` | VODKA disables all native mods, Horizon included |

### Key conflict

VODKA binds **F11** as well: with performance alerts set to *Always* it hides or shows the alert bar, and while a warning is on screen it dismisses alerts until the game restarts. That is why Horizon opens on **F4**, which neither VODKA nor the title uses. If you set `LARP_MENU_KEY` to `F9`, `F10` or `F11`, both the tuning menu and VODKA react to the same press.

## Controls

| Action | Keyboard | Gamepad | Effect |
|---|---|---|---|
| Up / down | `↑` `↓` | D-pad / left stick | Move the cursor |
| Left / right | `←` `→` | D-pad / left stick | Adjust a value / turn the page |
| Switch section | `Page Down` / `Page Up` | — | Next / previous tuning section |
| Confirm | `Enter` | `A` | Enter / confirm |
| Back | `Esc` / `Backspace` | `B` | Up one level |
| Hide | `F4` or the configured key | — | Close the menu |

While the menu is open, the game itself receives no keyboard or gamepad input.

## Building

Requirements:

- Windows
- Rust 1.88 or newer (edition 2024)
- DXC: the path named by the `DXC` environment variable first, else `Windows Kits\10\bin\<newest>\x64\dxc.exe` (shipped with the Windows SDK), else `dxc` on `PATH`

```powershell
cargo build --release
```

The output is `target/release/horizon.dll`; rename it to `Horizon.asi` and drop it into the `mods` folder.

`build.rs` compiles `src/fui/fui.hlsl` to DXIL with DXC at build time, and `.cargo/config.toml` pins the static CRT (`+crt-static`), so the result needs no extra runtime.

## Configuration

| Environment variable | Effect |
|---|---|
| `LARP_MENU_KEY` | The key that opens the menu, `F4` by default. Accepts `F1`–`F24`, `INS`, `DEL`, `HOME`, `END`, `PGUP`, `PGDN`, `TAB`, `SPACE`, a letter or a digit, or a raw virtual-key code such as `0x73`. Read at start-up |
| `LARP_VEH_MENU=0` | Turns the tuning menu off |
| `HORIZON_NO_OVERLAY=1` | Skips drawing the menu over the frame, leaving the rest of the mod running (for telling a stutter of the draw apart from the rest) |

## Logging

Written to `horizon-asi.log` next to the game; if that is not writable, to `%LOCALAPPDATA%\horizon\horizon-asi.log`.

## Credits

This project is derived from **REDLINE** by [jackonick](https://github.com/jackonick):
**https://github.com/jackonick/redline-menu**

Reused as-is from REDLINE (GPL-3.0-or-later):

- `vehmenu` — the tuning menu
- `horizon_tune` — tune data and strings
- `fstyle`, `fui` — interface style and drawing (including the HLSL shaders)
- `bench_route` and its submodules (`handling`, `wheels`, `stance`, `smoke`, `carvol`, `enginesnd`) — the game-side native calls

Written for this plugin:

- `title` — finds the game image in-process instead of being handed it by the loader
- `input` — a low-level keyboard hook in place of the layer's gameinput hook
- `overlay` — draws over the layer's swap chain

The approach to locating native handlers in the game follows **ViceHook** (MIT).

## License

GPL-3.0-or-later; the full text is in [LICENSE.txt](LICENSE.txt).

As a derivative of REDLINE, this project is released under GPL-3.0 as well; keep the license and the credits above when redistributing.
