<p align="center">
  <img src="docs/icon.png" width="96" alt="">
</p>

<h1 align="center">glasscap</h1>

<p align="center">
  A tiny, open-source FPS limiter for Windows with a liquid glass window.<br>
  Pick a game, pick a frame rate, get evenly paced frames.
</p>

<p align="center">
  <a href="https://github.com/samuelthomask/glasscap/releases/latest"><b>Download</b></a> ·
  <a href="#how-to-use-it">How to use</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#česky">Česky</a>
</p>

<p align="center">
  <img src="screenshot.png" width="400" alt="The glasscap window, rendered with sample data">
</p>

## What it is

A frame limiter in the spirit of the one in RivaTuner Statistics Server (RTSS),
and nothing else. It holds a running game at the frame rate you choose, so frames
leave at regular intervals instead of in bursts.

- Any frame rate from 10 to 1000, decimals included (`29.97`); presets
  30, 60, 120, 144, 165, 240.
- Live frame time graph with mean, deviation, 99th percentile and maximum.
- Dark liquid glass window with smooth animations, in English or Czech.
- Closing the window keeps glasscap next to the clock, using no CPU.
- Change or switch off the limit while the game runs.
- No overlay and no service. The limit lives inside the game, so it keeps
  working even after you quit glasscap.
- Written in Rust. The program and its hook are each well under 1 MB.
- Offers new versions: one click downloads and installs them.
- Free and open source under the [MIT license](LICENSE). No telemetry.

> **Anti-cheat warning:** glasscap loads a DLL into the game. Use it **only** with
> games that have no anti-cheat, such as single-player games. Anti-cheat software
> can ban you for this.

## Requirements

- 64-bit Windows 10 (1809 or newer) or Windows 11. Developed and tested on
  Windows 11 only.
- A 64-bit game that renders with **Direct3D 10, 11 or 12**.
- Not supported: Direct3D 9, OpenGL, Vulkan, 32-bit games.

## Download and install

From the [latest release](https://github.com/samuelthomask/glasscap/releases/latest):

- **`glasscap-x.y.z-setup.exe`** installs for the current user (no administrator
  rights) into a folder you can choose, with shortcuts and an uninstaller.
  English and Czech. It updates an existing installation in place.
  For scripts: `/S` installs silently, `/D=<folder>` sets the folder.
- **`glasscap-x.y.z-portable.zip`**: unpack anywhere and run `glasscap.exe`. Keep
  `glasscap_hook.dll` next to it.
- `SHA256SUMS.txt` has the checksums.

The files are **not code-signed**. Windows SmartScreen will say "Windows protected
your PC" (*More info → Run anyway*), and an antivirus may object; see
[below](#antivirus-warnings).

## How to use it

1. Start the game.
2. Start glasscap, choose the game from the list, choose the frame rate (a preset,
   `−`/`+`, the mouse wheel, or click the number and type).
3. Press **Turn limit on**.

The limit ends when the game exits, so turn it on again after restarting the
game; the last game, frame rate and language are remembered.

- The **close button** (and Alt+F4) hides the window to the notification area
  next to the clock; Windows may keep the icon behind the `^` arrow. Click it to
  bring the window back, or right-click it to turn the limit off or **Quit**.
- The **minimise button** goes to the taskbar as usual.
- Switch language with **CZ / EN** at the top. The first start follows your
  Windows regional settings.

### Updates

When you open the window, at most once a day, glasscap asks github.com which
release is the latest. Nothing about you or your games is sent (GitHub sees your
IP address, as with any visit). If there is a newer one, a button at the bottom
downloads its setup, checks it against `SHA256SUMS.txt`, installs it and starts
glasscap again. Close a game you have limited first. A portable copy opens the
download page instead. Turn the check off with **Check for updates** in the menu
of the icon next to the clock. This is the only network access.

If the game runs as administrator, run glasscap as administrator too. The setup
quits a running glasscap by itself; close a game it is limiting before updating.

From a script or shortcut:

```powershell
glasscap.exe --name game.exe --fps 36
glasscap.exe --name game.exe --off
```

### Choosing a frame rate

- Pick a rate the game can **hold**. A limiter evens out frame times only when the
  machine is faster than the limit.
- On a fixed 60 Hz screen, 30 or 60 look even; values such as 40 or 45 do not
  (unless the screen has variable refresh rate).
- **Frame generation:** the limit counts every presented frame, generated ones
  included. With 2x generation, a limit of 60 means at most 30 rendered frames.
  Observed with FSR 2x in one Direct3D 12 game; others may differ.
- It does not remove freezes caused by shader compilation or loading.

## How it works

1. A short-lived helper process (`glasscap.exe --probe`) creates a throwaway swap
   chain and records where `IDXGISwapChain::Present` and `Present1` are inside the
   system `dxgi.dll`.
2. glasscap loads `glasscap_hook.dll` into the game (`CreateRemoteThread` +
   `LoadLibraryW`). The hook detours those two functions with
   [MinHook](https://github.com/TsudaKageyu/minhook).
3. Before each present, the hook waits until the frame is due: it sleeps on a
   high-resolution waitable timer, then spins on `QueryPerformanceCounter` for the
   last fraction of a millisecond (0.2 to 2 ms, adapted to the timer's recent
   lateness). Deadlines advance by exactly one period, so there is no drift; after
   a late frame the schedule restarts instead of rushing the next ones.
4. The window and the hook share a small block of memory: the chosen frame rate
   one way, frame timestamps for the graph the other.

The DLL stays loaded until the game exits. It creates no lasting threads of its
own and works only inside the game's present call.

### What it costs

| | |
|---|---|
| Window hidden next to the clock | no measurable CPU; about 0.4 MB in memory (2 MB private bytes) |
| After **Quit** | no glasscap process at all |
| Window open, nothing happening | no measurable CPU; about 11 MB private memory |
| An animation (hover, preset change, opening the list) | about 0.1 s of CPU time, once |
| Inside the game | the short spin before each frame: a test app with no work of its own used about 2.6 % of one CPU core at 30 FPS, 13 % at 144, 20 % at 240 |

The window is plain Win32 with software drawing, so it never loads Direct3D or the
display driver. Animation timers run only while something moves, and the live
readout only while the window is in front.

### How well it works

Measured when frames are handed to Direct3D, not when they appear on screen.
Windows 11, i5-12400F, RX 9070 XT.

Bundled test app (D3D11 and D3D12, `Present` and `Present1`):

| Limit | Mean frame time | Standard deviation |
|---|---|---|
| 30 FPS | 33.333 ms | typically 0.02-0.2 ms |
| 47.5 FPS | 21.053 ms | typically 0.02-0.15 ms |
| 240 FPS | 4.167 ms | typically 0.03-0.3 ms |

With a heavy game occupying most of the CPU at the same time, the deviation was
more often 0.3-1.5 ms, with occasional single late frames.

In one Direct3D 12 game with FSR 2x frame generation, alternating the limit off
and 60 (three 20-second blocks each): the deviation of present intervals was
18.6 ms without the limit and 7.3 ms with it, at about the same average frame
rate (49.8 and 49.0 FPS).

**No side-by-side comparison with RTSS has been made.** RTSS also offers scanline
and edge sync modes, Reflex, per-game profiles applied automatically, an in-game
overlay, and Direct3D 9, OpenGL, Vulkan and 32-bit support. glasscap has none of
these.

## Antivirus warnings

Loading a DLL into another process and detouring its functions is also what some
malware does, so Windows Defender or another antivirus may flag or delete
glasscap. All source code is here; you can read it and build it yourself. Add an
exclusion only for a copy you trust, and only if you accept that risk.

## Build from source

Needs Rust (stable, MSVC) and the Visual Studio C++ build tools.

```powershell
cargo build --release
```

The result is in `target\x86_64-pc-windows-msvc\release\`.

```powershell
cargo build --release --workspace
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify.ps1
```

The two commands above build and run the limiter test. To make the setup and the
portable zip:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\release.ps1
```

| Folder | Contents |
|---|---|
| `crates/app` | window, injector, command line |
| `crates/hook` | the DLL with the limiter |
| `crates/common` | memory shared between them |
| `crates/testapp` | D3D11/D3D12 app that prints frame time statistics |
| `crates/setup` | the installer and uninstaller |
| `scripts` | limiter test, release build, icon generator |

Bug reports and pull requests are welcome in
[Issues](https://github.com/samuelthomask/glasscap/issues).

## Česky

**glasscap** je malý omezovač FPS pro Windows s otevřeným zdrojovým kódem,
obdoba limiteru z RivaTuneru. Drží hru na zvolené hodnotě, aby snímky chodily
v pravidelných rozestupech.

**Jen pro hry bez anti-cheatu.** Podporuje 64bitové hry přes DirectX 10, 11
a 12. Nepodporuje DirectX 9, OpenGL, Vulkan ani 32bitové hry.

1. Stáhněte instalátor z [poslední verze](https://github.com/samuelthomask/glasscap/releases/latest).
   Není podepsaný, takže SmartScreen ukáže varování (*Další informace → Přesto spustit*).
2. Spusťte hru a potom glasscap.
3. Vyberte hru, nastavte FPS a klikněte na **Zapnout limit**.

- **Křížek** schová okno k hodinám (ikona může být pod šipkou `^`). Tam nebere
  žádné CPU. Kliknutím okno vrátíte, pravým tlačítkem limit vypnete nebo program
  **ukončíte**.
- Jazyk přepnete nahoře tlačítkem **CZ / EN**.
- Limit běží uvnitř hry, i když glasscap ukončíte. Po restartu hry ho znovu zapněte.
- Zvolte hodnotu, kterou počítač zvládne udržet. Na 60Hz monitoru je rovnoměrných
  30 nebo 60.
- Při generování snímků limit počítá **i dopočítané snímky**: u 2x znamená 60
  nejvýš 30 skutečných.
- Záseky při kompilaci shaderů a načítání limit neodstraní.
- Antivirus může program označit, protože vkládá DLL do jiného procesu.
- Pokud hra běží jako správce, spusťte jako správce i glasscap.
- **Aktualizace:** při otevření okna, nejvýš jednou denně, se glasscap zeptá
  GitHubu na poslední verzi (nic o vás neposílá). Novou verzi nainstaluje
  tlačítko dole. Je to jediný přístup k síti a jde vypnout v nabídce ikony
  u hodin (**Kontrolovat aktualizace**).

## License

[MIT](LICENSE). Uses [minhook-rs](https://github.com/Jakobzs/minhook) /
[MinHook](https://github.com/TsudaKageyu/minhook) (BSD-2-Clause) and
[windows-rs](https://github.com/microsoft/windows-rs) (MIT/Apache-2.0); see
[THIRD-PARTY.md](THIRD-PARTY.md).
