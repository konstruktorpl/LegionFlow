# LegionFlow

Ultra-lightweight Rust smart fan and thermal controller for **Lenovo Legion 5 15IMH05** (`EFCN` BIOS, ITE `IT8227E` Embedded Controller) on Windows 11.

Built to eliminate lingering idle fan noise and slow post-load spin-down without legacy vulnerable kernel drivers (`RwDrv.sys` / `WinRing0`) or heavy background UI frameworks.

> **Download:** Grab the ready-to-run `legion-fan.exe` or zip archive from **[Releases](https://github.com/konstruktorpl/LegionFlow/releases/latest)**.

![LegionFlow Dashboard](assets/dashboard.png)

## Features

- **Minimal memory footprint in tray:** Single native Rust binary (~1 MB). Runs silently in the system tray (~12 MB Working Set / ~2 MB private memory). Clicking the tray spawns an on-demand WebView2 UI child process (`--ui`); closing the window exits the UI process completely and returns 100% of its memory to Windows.
- **Direct EC 9-point fan curve control via signed PawnIO:** Talks to `\Device\PawnIO` using the officially signed `LpcIO.bin` module over Super I/O ports `0x4E/0x4F` (I2EC) — compatible with Windows 11 `VulnerableDriverBlocklist`.
- **Smart Cooldown (anti-hang hysteresis reset):** Detects when heavy CPU/GPU load drops and temperatures begin falling (`dT/dt <= 0`), then pulses EC hysteresis reset registers (`0xC534`, `0xC634..0xC636`) so fans drop immediately instead of lingering for minutes.
- **Idle Turbo Boost suppression:** Optionally suppresses aggressive background Turbo Boost spikes on idle via Windows Power API (`PERFBOOSTMODE`), restoring full boost automatically as soon as real load appears.
- **dGPU sleep guard (Optimus-friendly):** Queries NVIDIA `nvml.dll` only when the EC GPU sensor reports `>= 40°C` so monitoring never wakes a sleeping GTX 1650 from D3cold.
- **Live thermal & noise diagnostics:** Shows top CPU processes, active GPU processes, board/VRM (`IC`) thermal soak, and active EC curve step.
- **Hardware safety invariants:** Verifies EC Chip ID `0x8227` before any write, automatically backs up the factory EC table (`%APPDATA%\LegionFlow\stock_curve_backup.json`), clamps high-temperature steps to safe minimum speeds, and restores the exact factory curve on demand or exit.
- **Bilingual UI & Tray:** English by default, with an instant `English / Русский` switcher in Settings.

## Supported Hardware

- Tested on **Lenovo Legion 5 15IMH05** (`82AU`, BIOS `EFCN56WW`, Intel Core i7-10750H + NVIDIA GeForce GTX 1650, Windows 11 Pro).
- Uses the `ec_register_offsets_v0` / `model_efcn` EC register map (`IT8227E`, Chip ID `0x8227`). Refuses to write to EC if Chip ID does not match `0x8227`.

> **Anti-cheat note:** Kernel hardware drivers such as PawnIO may conflict with strict kernel anti-cheats (e.g., FACEIT AC).

## Prerequisites

- **[PawnIO](https://github.com/namazso/PawnIO.Setup/releases/latest)** signed Windows driver (`PawnIO_setup.exe`)
- **Administrator privileges** for EC access (can be configured for UAC-free autostart via Task Scheduler directly in Settings)
- *(Only if building from source)* **Rust toolchain** (`stable-x86_64-pc-windows-msvc` + Visual Studio C++ Build Tools)

## Quick Start

1. **Install the signed [PawnIO](https://github.com/namazso/PawnIO.Setup/releases/latest) driver.**
2. **Download `legion-fan.exe`** from [Releases](https://github.com/konstruktorpl/LegionFlow/releases/latest) (or build from source with `cargo build --release`).
3. **(Optional) Run a read-only hardware probe** from an elevated PowerShell:
   ```powershell
   .\legion-fan.exe --probe
   ```
   Verifies Chip ID `0x8227`, prints your live sensors and factory EC fan curve, and saves a factory backup to `%APPDATA%\LegionFlow\stock_curve_backup.json`.
4. **Launch LegionFlow** as Administrator:
   ```powershell
   .\legion-fan.exe --open-ui
   ```
   Enable **Start with Windows (no UAC)** inside **Settings** for automatic background startup in the system tray.
5. **Try without EC hardware / admin privileges (simulation mode):**
   ```powershell
   .\legion-fan.exe --mock --open-ui
   ```

## CLI Flags

- `--probe` — Read-only EC diagnostics, live sensor readout, factory curve dump & backup
- `--open-ui` — Start tray daemon and immediately open the dashboard window
- `--mock` — Run with a built-in thermal & EC physics simulator (no PawnIO/admin required)
- `--ui --port <PORT>` — Internal flag used by the tray daemon to spawn the on-demand UI process

## Credits & Third-Party Notices

- **[LenovoLegionLinux](https://github.com/johnfanv2/LenovoLegionLinux)** — Reverse-engineered `IT8227E` / `EFCN` EC register offsets and fan curve layout.
- **[PawnIO](https://github.com/namazso/PawnIO)** & **[PawnIO.Modules](https://github.com/namazso/PawnIO.Modules)** by `namazso` — Signed kernel hardware access driver and `LpcIO.bin` module (`LGPL-2.1-or-later`, license included in `drivers/COPYING`).

## License

`LegionFlow` source code is licensed under the [MIT License](LICENSE).
