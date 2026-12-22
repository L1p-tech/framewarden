//! Test program for the Windows hook, like vkcube for the Vulkan layer: clears
//! a Direct3D 11 window for a few seconds as fast as it can and prints the
//! frame times Framewarden logged. With `load` it loads framewarden_hook.dll
//! from its own folder after its swap chain exists, like the app does with a
//! running game; otherwise the running app has to find it.
//!
//! dxspin [seconds] [present1] [load]

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{Interface, w};

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    let mut args = std::env::args().skip(1);
    let seconds: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(4);
    let rest: Vec<String> = args.collect();
    let use_present1 = rest.iter().any(|a| a == "present1");
    let load = rest.iter().any(|a| a == "load");

    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("dxspin"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("dxspin"),
            w!("Framewarden dxspin"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            640,
            360,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        let desc = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC { Width: 640, Height: 360, Format: DXGI_FORMAT_R8G8B8A8_UNORM, ..Default::default() },
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            OutputWindow: hwnd,
            Windowed: true.into(),
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let mut swap_chain = None;
        let mut device = None;
        let mut context = None;
        D3D11CreateDeviceAndSwapChain(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&desc),
            Some(&mut swap_chain),
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let (swap_chain, device, context): (IDXGISwapChain, ID3D11Device, ID3D11DeviceContext) =
            (swap_chain.unwrap(), device.unwrap(), context.unwrap());
        let back_buffer: ID3D11Texture2D = swap_chain.GetBuffer(0)?;
        let mut target = None;
        device.CreateRenderTargetView(&back_buffer, None, Some(&mut target))?;
        let target = target.unwrap();
        let swap_chain1: Option<IDXGISwapChain1> = if use_present1 { Some(swap_chain.cast()?) } else { None };
        if load {
            let dll = std::env::current_exe().unwrap().with_file_name("framewarden_hook.dll");
            let wide: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
            windows::Win32::System::LibraryLoader::LoadLibraryW(windows::core::PCWSTR(wide.as_ptr()))?;
        }

        let start = Instant::now();
        let mut frames = 0u64;
        while start.elapsed() < Duration::from_secs(seconds) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let t = (frames % 120) as f32 / 120.0;
            context.ClearRenderTargetView(&target, &[t, 0.3, 1.0 - t, 1.0]);
            let hr = match &swap_chain1 {
                Some(sc1) => sc1.Present1(0, DXGI_PRESENT(0), &DXGI_PRESENT_PARAMETERS::default()),
                None => swap_chain.Present(0, DXGI_PRESENT(0)),
            };
            hr.ok()?;
            frames += 1;
        }
        let _ = DestroyWindow(hwnd);
        println!("presented {frames} frames in {seconds} s ({:.1} FPS)", frames as f64 / seconds as f64);
    }

    let log = std::env::temp_dir().join(format!("framewarden-{}", std::process::id()));
    let Ok(data) = std::fs::read(&log) else {
        println!("no Framewarden log at {}: the hook was not loaded", log.display());
        std::process::exit(1);
    };
    let _ = std::fs::remove_file(&log);
    let header = match data.get(..4) {
        Some(b"FWL3") => 32usize,
        Some(b"FWL2") => 24usize,
        _ => {
            println!("unexpected Framewarden log header");
            std::process::exit(1);
        }
    };
    let slots = u32::from_le_bytes(data[4..8].try_into().unwrap()) as u64;
    let count = u64::from_le_bytes(data[8..16].try_into().unwrap());
    let n = count.min(slots);
    let ms: Vec<f64> = (count - n..count)
        .map(|i| {
            let at = header + (i % slots) as usize * 4;
            u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as f64 / 1e6
        })
        .skip(30)
        .collect();
    if ms.is_empty() {
        println!("logged fewer than 31 frames ({n} total)");
        return Ok(());
    }
    let avg = ms.iter().sum::<f64>() / ms.len() as f64;
    let jitter = (ms.iter().map(|m| (m - avg).powi(2)).sum::<f64>() / ms.len() as f64).sqrt();
    let max = ms.iter().cloned().fold(0.0, f64::max);
    println!("logged {} frames: avg {avg:.3} ms ({:.1} FPS), jitter {jitter:.3} ms, max {max:.3} ms", ms.len(), 1000.0 / avg);
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
