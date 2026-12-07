# glasscap

A tiny FPS limiter for Windows in Rust, in the spirit of the RivaTuner Statistics
Server (RTSS) frame limiter: pick a running game, pick any frame rate, get even
frame times. Small "liquid glass" window with a live frame time graph, no in-game
overlay, no background process.

<img src="screenshot.png" width="360" alt="glasscap window, Czech locale, rendered with sample data">

[Česky](#česky)

> **Anti-cheat:** glasscap injects a DLL into the game. Use it **only** with games
> that have no anti-cheat. Anti-cheat software can ban you for this.

## What it supports

- 64-bit games presenting through DXGI (Direct3D 10, 11 and 12).
- **Not** supported: Direct3D 9, OpenGL, Vulkan, 32-bit games.
- Windows 11 22H2 or newer for the acrylic background (older versions get a solid one).

## Build

Needs Rust (stable, MSVC) and the Visual Studio C++ build tools.

```powershell
cargo build --release
```

The result is in `target\x86_64-pc-windows-msvc\release\`: keep `glasscap.exe`
and `glasscap_hook.dll` next to each other.

## Use

1. Start the game.
2. Start `glasscap.exe`, choose the game, choose the frame rate
   (preset 30/60/120/144/165/240, `−`/`+`, mouse wheel, or click the number and type, e.g. `29.97`).
3. Press **Turn limit on**.

The graph shows the last frame times with the target as the middle line, so even
pacing is a flat line. It updates once a second while the window is in front.

The limit lives inside the game, so you can close the window afterwards. It ends
when the game exits; after a restart of the game, turn it on again (the last game
and frame rate are remembered).

After updating glasscap, restart any game that still has the old version loaded.

Command line, for launch scripts:

```powershell
glasscap.exe --name larp.exe --fps 36
glasscap.exe --name larp.exe --off
```

Pick a frame rate the game can **hold**. A limiter evens out frame times only
when the machine is faster than the limit. It does not remove stutter caused by
shader compilation or loading: those freezes stay.

With frame generation, the limit counts **every presented frame, generated ones
included**: with 2x generation, a cap of 60 means at most 30 rendered frames, and
a cap of 30 would leave about 15. Observed with FSR 2x in one Direct3D 12 game;
other games and generators may differ.

## Windows Defender and other antivirus

Loading a DLL into another process (`CreateRemoteThread` + `LoadLibraryW`) and
detouring functions is also what some malware does, so Defender or another
antivirus may flag or delete `glasscap.exe` or `glasscap_hook.dll`. The binaries
are unsigned. Build them yourself from this source; add an exclusion only for the
folder with your own build, and only if you accept that risk.

## How it works

- A short-lived helper process (`glasscap.exe --probe`) creates a throwaway swap
  chain and records where `IDXGISwapChain::Present` and `Present1` are inside the
  system `dxgi.dll`.
- The app loads `glasscap_hook.dll` into the game, which detours those two
  functions with [MinHook](https://github.com/TsudaKageyu/minhook).
- Before each present the hook waits for the frame's deadline: a high-resolution
  waitable timer, then a short spin on `QueryPerformanceCounter`. The spin adapts
  to how late the timer has recently woken (0.2 to 2 ms). Deadlines advance by
  exactly one period, so there is no drift; after a late frame the schedule
  restarts instead of rushing the next frames.
- The frame rate and the frame timestamps for the graph go through a small named
  shared memory block, so a change takes effect on the next frame. The DLL stays
  loaded until the game exits.

### What runs while you play

Close the window and no glasscap process exists. What remains is the hook inside
the game: no threads of its own, work only inside the game's present call. The
cost is the short spin before each frame (see below).

### Compared with RTSS

The same general approach as RTSS's default limiter: wait at present time, mostly
asleep, with a busy-wait at the end. **No side-by-side measurement against RTSS
has been made**, so no claim that it is equal or better. RTSS has much that
glasscap lacks: scanline sync and front/back edge sync modes, Reflex mode,
per-game profiles applied automatically, an in-game overlay, Direct3D 9, OpenGL,
Vulkan and 32-bit support.

### Why plain Win32 and GDI

A UI toolkit or a GPU-drawn UI would load Direct3D and the display driver, tens of
megabytes. The window is drawn in software. The background and all the glass that
bends it are rendered once and cached; a repaint only adds text, highlights and
the graph. It bends its own wallpaper, not the desktop behind the window (that
would need continuous screen capture); the desktop only shows through as blur.

## Measured

Windows 11, i5-12400F, RX 9070 XT, 150 % scaling.

| Window | Value |
|---|---|
| Private working set, open / minimised | about 6 MB / 1 MB |
| CPU while in the background or minimised | none measurable (no timer runs) |
| One repaint | about 2-3 ms (6-8 ms with the game list open) |
| `glasscap.exe` / `glasscap_hook.dll` size | about 490 KB / 220 KB |

## Windows Defender and other antivirus

Loading a DLL into another process (`CreateRemoteThread` + `LoadLibraryW`) and
detouring functions is also what some malware does, so Defender or another
antivirus may flag or delete `glasscap.exe` or `glasscap_hook.dll`. The binaries
are unsigned. Build them yourself from this source; add an exclusion only for the
folder with your own build, and only if you accept that risk.

## How it works

- A short-lived helper process (`glasscap.exe --probe`) creates a throwaway swap
  chain and records where `IDXGISwapChain::Present` and `Present1` are inside the
  system `dxgi.dll`.
- The app loads `glasscap_hook.dll` into the game, which detours those two
  functions with [MinHook](https://github.com/TsudaKageyu/minhook).
- Before each present the hook waits for the frame's deadline: a high-resolution
  waitable timer until 1 ms before it, then a spin on `QueryPerformanceCounter`.
  Deadlines advance by exactly one period, so there is no drift; after a late
  frame the schedule restarts instead of rushing the next frames.
- The frame rate is passed through a small named shared memory block, so changing
  it takes effect on the next frame. The DLL stays loaded until the game exits.

This is the same general approach RTSS takes (waiting at present time, mostly
passive with a short busy-wait). It is not a copy of RTSS and has no scanline
sync, back-edge sync or Reflex modes.

### Why plain Win32 and GDI

A UI toolkit or a GPU-drawn UI would load Direct3D and the display driver, tens of
megabytes. The window is drawn in software into one bitmap and lets DWM do the
blur. It repaints only on input, and when the live FPS readout changes; that
readout runs only while the window is in the foreground, so it costs nothing
while you play.

## Measured

Windows 11, i5-12400F, RX 9070 XT, 150 % scaling.

| Window | Value |
|---|---|
| Private working set | about 1.5–4 MB (total working set incl. shared system DLLs about 14–16 MB) |
| CPU while in the background or minimised | 0 (no timer runs) |
| CPU while idle with the window open | under 0.1 ms per second |
| One repaint | about 10 ms (at most once a second for the live readout while focused) |
| `glasscap.exe` / `glasscap_hook.dll` size | about 430 KB / 210 KB |

Bundled test app (D3D11 and D3D12, `Present` and `Present1`):

| Limit | Mean frame time | Typical standard deviation |
|---|---|---|
| 30 FPS | 33.333 ms | 0.02-0.2 ms |
| 47.5 FPS | 21.053 ms | 0.02-0.15 ms |
| 240 FPS (D3D12) | 4.167 ms | 0.03-0.3 ms |

These runs had a game running on the same machine. A few two-second windows then
had single late frames (standard deviation up to about 1.6 ms, worst frame about
11 ms off).

Cost inside the game: the test app, doing no work of its own, used about 2.6 % of
one core in total at a 30 FPS limit, 13 % at 144 and 20 % at 240.

To repeat the test:

```powershell
cargo build --release --workspace
powershell -ExecutionPolicy Bypass -File scripts\verify.ps1
```

## Česky

Malý omezovač FPS pro Windows, obdoba limiteru z RivaTuneru. **Jen pro hry bez
anti-cheatu.** Podporuje 64bitové hry přes DirectX 10/11/12.

1. Sestavte: `cargo build --release`
2. Spusťte hru a potom `glasscap.exe` (vedle musí být `glasscap_hook.dll`).
3. Vyberte hru, nastavte FPS a klikněte na **Zapnout limit**.

- Okno pak můžete zavřít, limit běží dál až do ukončení hry. Na pozadí pak
  neběží žádný další proces.
- Graf ukazuje časy snímků: čím rovnější čára, tím plynulejší obraz.
- Po aktualizaci glasscapu restartujte hru, která má načtenou starou verzi.
- Po restartu hry limit znovu zapněte (poslední hra a hodnota se pamatují).
- Zvolte hodnotu, kterou počítač zvládne udržet, jinak limit nepomůže.
- Vícesekundové záseky při kompilaci shaderů limit **neodstraní**, jen srovná
  běžné rozestupy snímků.
- Při generování snímků limit počítá **i dopočítané snímky**: u 2x znamená 60
  nejvýš 30 skutečných a 30 by nechalo jen asi 15. Ověřeno na jedné hře s FSR 2x.
- Defender nebo antivirus může program označit, protože vkládá DLL do jiného
  procesu. Sestavte si ho sami ze zdrojového kódu.
- Pokud hra běží jako správce, spusťte jako správce i glasscap.
- Rozhraní je česky, když máte v místním nastavení Windows češtinu.

## License

[MIT](LICENSE). Uses [minhook-rs](https://github.com/Jakobzs/minhook) /
[MinHook](https://github.com/TsudaKageyu/minhook) (BSD-2-Clause) and
[windows-rs](https://github.com/microsoft/windows-rs) (MIT/Apache-2.0).
