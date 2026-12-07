//! Presents empty frames as fast as it can and prints frame time statistics
//! once every two seconds.
//!
//! testapp [--d3d12] [--present1] [--seconds N] [--work MS] [--offscreen]

use std::time::{Duration, Instant};

use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn window_proc(w: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(w, m, wp, lp)
}

unsafe fn make_window(offscreen: bool) -> Result<HWND> {
    let class = w!("glasscap-testapp");
    let wc = WNDCLASSW { lpfnWndProc: Some(window_proc), lpszClassName: class, ..Default::default() };
    RegisterClassW(&wc);
    CreateWindowExW(
        if offscreen { WS_EX_NOACTIVATE } else { Default::default() },
        class,
        w!("glasscap testapp"),
        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        if offscreen { -4000 } else { 80 },
        if offscreen { -4000 } else { 80 },
        480,
        270,
        None,
        None,
        None,
        None,
    )
}

/// The device (and queue) must outlive the swap chain.
struct Gfx {
    chain: IDXGISwapChain1,
    _keep: Vec<windows::core::IUnknown>,
}

unsafe fn create(window: HWND, d3d12: bool) -> Result<Gfx> {
    let factory: IDXGIFactory2 = CreateDXGIFactory1()?;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: 480,
        Height: 270,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 3,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
        ..Default::default()
    };
    if d3d12 {
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device)?;
        let device = device.unwrap();
        let queue: ID3D12CommandQueue =
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?;
        let chain = factory.CreateSwapChainForHwnd(&queue, window, &desc, None, None)?;
        Ok(Gfx { chain, _keep: vec![device.cast()?, queue.cast()?] })
    } else {
        let mut device: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        let device = device.unwrap();
        let chain = factory.CreateSwapChainForHwnd(&device, window, &desc, None, None)?;
        Ok(Gfx { chain, _keep: vec![device.cast()?] })
    }
}

fn report(label: &str, times: &mut [f64]) {
    if times.is_empty() {
        return;
    }
    let n = times.len() as f64;
    let mean = times.iter().sum::<f64>() / n;
    let sd = (times.iter().map(|t| (t - mean).powi(2)).sum::<f64>() / n).sqrt();
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times[((n - 1.0) * q) as usize];
    println!(
        "{label} frames={} fps={:.3} mean={mean:.3}ms sd={sd:.3}ms min={:.3} p1={:.3} p99={:.3} max={:.3}",
        times.len(),
        1000.0 / mean,
        at(0.0),
        at(0.01),
        at(0.99),
        at(1.0),
    );
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value = |name: &str, default: f64| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let (d3d12, present1) = (flag("--d3d12"), flag("--present1"));
    let seconds = value("--seconds", 20.0);
    // Simulated CPU work per frame, in milliseconds.
    let work = Duration::from_secs_f64(value("--work", 2.0) / 1000.0);

    unsafe {
        let window = make_window(flag("--offscreen"))?;
        let gfx = create(window, d3d12)?;
        println!(
            "pid={} api={} call={}",
            std::process::id(),
            if d3d12 { "d3d12" } else { "d3d11" },
            if present1 { "Present1" } else { "Present" }
        );

        let start = Instant::now();
        let (mut last, mut window_start) = (Instant::now(), Instant::now());
        let mut times = Vec::new();
        while start.elapsed().as_secs_f64() < seconds {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            let busy = Instant::now();
            while busy.elapsed() < work {
                std::hint::spin_loop();
            }
            let hr = if present1 {
                gfx.chain.Present1(0, DXGI_PRESENT_ALLOW_TEARING, &DXGI_PRESENT_PARAMETERS::default())
            } else {
                gfx.chain.Present(0, DXGI_PRESENT_ALLOW_TEARING)
            };
            hr.ok()?;
            let now = Instant::now();
            times.push(now.duration_since(last).as_secs_f64() * 1000.0);
            last = now;
            if now.duration_since(window_start) >= Duration::from_secs(2) {
                report(&format!("t={:.0}s", start.elapsed().as_secs_f64()), &mut times);
                times.clear();
                window_start = now;
            }
        }
    }
    Ok(())
}
