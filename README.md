# glasscap

A tiny FPS limiter for Windows in Rust, in the spirit of the RivaTuner Statistics
Server (RTSS) frame limiter: pick a running game, pick any frame rate, get even
frame times. Small "liquid glass" window, no overlay, no background service.

![glasscap window (Czech locale)](screenshot.png)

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

The limit lives inside the game, so you can close the window afterwards. It ends
when the game exits; after a restart of the game, turn it on again (the last game
and frame rate are remembered).

Command line, for launch scripts:

```powershell
glasscap.exe --name larp.exe --fps 36
glasscap.exe --name larp.exe --off
```

Pick a frame rate the game can **hold**. A limiter evens out frame times only
when the machine is faster than the limit. It does not remove stutter caused by
shader compilation or loading: those freezes stay.

With frame generation (FSR/DLSS), the limit applies to what reaches the swap
chain, which is expected to include generated frames (cap 60 = about 30 rendered).
This has not been verified; try with frame generation off first.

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

| Limit | Mean frame time | Standard deviation |
|---|---|---|
| 30 FPS | 33.333 ms | 0.02–0.21 ms |
| 47.5 FPS | 21.053 ms | 0.02–0.12 ms |
| 240 FPS (D3D11 only) | 4.167 ms | 0.02–0.15 ms |

Cost inside the game: a spin of up to 1 ms per frame. The test app, doing no work
of its own, used about 3 % of one core in total at a 30 FPS limit.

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

- Okno pak můžete zavřít, limit běží dál až do ukončení hry.
- Po restartu hry limit znovu zapněte (poslední hra a hodnota se pamatují).
- Zvolte hodnotu, kterou počítač zvládne udržet, jinak limit nepomůže.
- Vícesekundové záseky při kompilaci shaderů limit **neodstraní**, jen srovná
  běžné rozestupy snímků.
- Při zapnutém generování snímků limit pravděpodobně počítá i generované snímky
  (neověřeno). Nejdřív zkuste bez generování.
- Defender nebo antivirus může program označit, protože vkládá DLL do jiného
  procesu. Sestavte si ho sami ze zdrojového kódu.
- Pokud hra běží jako správce, spusťte jako správce i glasscap.
- Rozhraní je česky, když máte v místním nastavení Windows češtinu.

## License

[MIT](LICENSE). Uses [minhook-rs](https://github.com/Jakobzs/minhook) /
[MinHook](https://github.com/TsudaKageyu/minhook) (BSD-2-Clause) and
[windows-rs](https://github.com/microsoft/windows-rs) (MIT/Apache-2.0).
