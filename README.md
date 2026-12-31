# Horizon

**English** | [简体中文](README.zh-CN.md)

Vehicle tuning menu for GTA VI, shipped as a standalone ASI plugin.

> **Unofficial mod**: Horizon is a free, unofficial, offline single-player mod. It is not affiliated with, endorsed by, or sponsored by Rockstar Games or Take-Two Interactive, or by Microsoft Corporation. Grand Theft Auto, GTA and GTA VI are trademarks of Take-Two Interactive; Forza Horizon is a trademark of Microsoft Corporation. No game files or game assets are included.

Press **F4** in game to open the tuning screen and adjust the car you are driving — power, top speed, handling, stance and engine sound — live, with tunes saved per car model. The key is configurable: set `HORIZON_MENU_KEY` to use another one.

The last section, **Settings**, switches the interface language while the game runs (English, Simplified Chinese, Russian, German, French, Spanish, Brazilian Portuguese), and holds the **Speedometer** group: style (Analogue / Digital / Off), horizontal and vertical offset, and size. It also holds the driver assists, each in a group of its own: **ABS** (switch and front braking share), **Traction control** (slip limit and power cut) and **Launch control** (target RPM). Traction control and launch control start off; ABS is the game's own and starts on. The interface, speedometer and assists are global and kept in `settings.txt` for the next start; tunes stay per car model in `tunes.txt`.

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
| Wheels | Camber, track width and tire width |
| Stance | Ride height and stance |
| Driver assists | ABS switch and front bias, traction control (slip limit, power cut), launch control (target RPM) |
| Saved tunes | Kept per car model: a change is written to disk and restored when you get into that car again |
| Named presets | Save, load and overwrite tune snapshots per car model |
| Reset to stock | Restore the stock setup, after a confirmation |
| Charts | Gear-ratio chart and torque / power chart beside the tune |
| Speedometer | Analogue / Digital HUD; movable, resizable, and lifts above the game's own bottom-right UI; stays visible in races above the lap, place and time; shows ABS, LC and TCR badges |

## Install

Horizon is an ASI plugin and needs an environment that loads `.asi` files. With [VODKA](https://github.com/skuza-oss/vodka):

1. Install VODKA and finish its first-run setup in the launcher.
2. Open **Mods → Folders → Open folder** — this opens the `mods` folder beside `vodka.exe`.
3. Copy `Horizon.asi` into that folder, refresh the list in the launcher and switch Horizon on.
4. Close the game if it is running: the next launch uses the enabled files.
5. Start the game, get into a vehicle and press **F4**.

Any other ASI loader works too, its `mods` folder included; no separate loader is needed with VODKA.

## Controls

| Action | Keyboard | Gamepad | Effect |
|---|---|---|---|
| Up / down | `↑` `↓` | D-pad / left stick | Move the cursor |
| Left / right | `←` `→` | D-pad / left stick | Adjust a value / turn the page |
| Switch section | `Page Down` / `Page Up` | — | Next / previous tuning section |
| Confirm | `Enter` | `A` | Enter / confirm |
| Back | `Esc` / `Backspace` | `B` | Up one level |
| Reset to stock | `R` | — | Ask to put the car back to stock, from any section |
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
| `HORIZON_MENU_KEY` | The key that opens the menu, `F4` by default. Accepts `F1`–`F24`, `INS`, `DEL`, `HOME`, `END`, `PGUP`, `PGDN`, `TAB`, `SPACE`, a letter or a digit, or a raw virtual-key code such as `0x73`. Read at start-up |
| `HORIZON_LANG` | The interface language: `en`, `zh-CN`, `ru`, `de`, `fr`, `es`, `pt-BR`. Overrides the pick kept by the Settings section; without either, the system's UI language is used when it is one of these, else English |
| `LARP_DATA_DIR` | Set by the host layer (VODKA): saved files live in `<dir>\horizon\` — `tunes.txt` (one line per car model), `presets.txt` (named presets) and `settings.txt` (language, speedometer, driver assists). Without it, `%LOCALAPPDATA%\horizon\` |
| `HORIZON_VEH_MENU=0` | Turns the tuning menu off |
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
- `bench_route` and its submodules (`handling`, `wheels`, `stance`, `smoke`, `hud_probe`, `carvol`, `enginesnd`) — the game-side native calls

Written for this plugin:

- `title` — finds the game image in-process instead of being handed it by the loader
- `input` — a low-level keyboard hook in place of the layer's gameinput hook
- `overlay` — draws over the layer's swap chain
- `speedo` — the speedometer HUD (Analogue and Digital layouts, style inspired by the Forza Horizon games, with the ABS / LC / TCR assist badges)
- `assists` and `abs_probe` — traction control, launch control and the ABS switch, plus the ABS probe behind the HUD's ABS badge

REDLINE in turn builds on earlier community work; our thanks to its authors as well:

- **larp** and **VIctory** by Marvisak and contributors (GPL-3.0-or-later) — the base REDLINE is built on
- **Menyoo DX12** (Menyoo for GTA VI, [joeplenty/menyoo-dx12](https://github.com/joeplenty/menyoo-dx12), MIT) — reference for some vehicle functions and offsets of this build
- **OpenVI**, **SixNG** and **SparkIV** — game data research
- **Fira Sans Condensed**, **Archivo**, **Noto Sans** and **Noto Sans SC** (SIL Open Font License 1.1) — the interface's fonts, rendered into its glyph atlas

Other open-source projects that helped along the way:

- **ViceHook** ([0x000NULL/vicehook](https://github.com/0x000NULL/vicehook), MIT) — the approach to locating native handlers in the game
- **Kerosene** ([ACDevkit/Kerosene](https://github.com/ACDevkit/Kerosene), MIT) — references for the game's vehicle components and tuning fields
- **VISE** ([letilav0/VISE](https://github.com/letilav0/VISE), MIT) — the speedometer's visibility natives and game state checks
- **DriveHUD** and its bundled **Evail / Z-ROX** ([evaildev/DriveHUD](https://github.com/evaildev/DriveHUD), GPL-3.0) — the approach of asking the game's own HUD movie (`hitTestPoint`) whether the speedometer's corner is occupied, and the build 1.0.2.1 Scaleform layout offsets
- **Manual 6** ([jackonick/Manual-6](https://github.com/jackonick/Manual-6), GPL-3.0-or-later) — the horsepower reading is taken from its gearbox hook only when the host layer provides it; this standalone plugin does not include it, so the power row falls back to a multiplier

Horizon is not affiliated with or endorsed by Microsoft Corporation. Forza Horizon is a trademark of Microsoft Corporation; the speedometer's layout is inspired by the Forza Horizon HUD and is drawn with our own materials and the fonts listed above.

Third-party license texts are in [THIRD-PARTY.md](THIRD-PARTY.md).

## License

GPL-3.0-or-later; the full text is in [LICENSE.txt](LICENSE.txt).

As a derivative of REDLINE, this project is released under GPL-3.0 as well; keep the license and the credits above when redistributing.
