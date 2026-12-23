//! Which GPU renders the glass (and the genie). `D3D11CreateDevice(None, ..)` takes whatever
//! adapter Windows lists first: on a laptop with two GPUs that can be the discrete one, which then
//! never sleeps, and every capture frame crosses from one GPU to the other.
//!
//! The choice: the adapter that drives the monitor the glass is on (no cross-adapter copy, and
//! that GPU is awake anyway while it scans the monitor out), else the one Windows calls minimum
//! power, else the system's default. A docked laptop whose external monitor hangs on the
//! discrete GPU renders there; undocked (a display change restarts the renderer) it moves to the
//! integrated one. Glass on a second monitor of the other GPU still works: Windows copies its
//! frames across.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;

use super::some;

/// One adapter, listed in minimum-power order.
struct Found {
    adapter: IDXGIAdapter1,
    name: String,
    traits: Traits,
}

#[derive(Clone, Copy)]
struct Traits {
    /// Microsoft's software renderer (never picked here).
    software: bool,
    /// Drives the wanted monitor.
    drives: bool,
}

/// The order to try adapters in (indices into a minimum-power list).
fn order(list: &[Traits]) -> Vec<usize> {
    let hw = |i: &usize| !list[*i].software;
    let mut v: Vec<usize> = (0..list.len()).filter(hw).filter(|i| list[*i].drives).collect();
    v.extend((0..list.len()).filter(hw).filter(|i| !list[*i].drives));
    v
}

unsafe fn find(mon: HMONITOR) -> Result<Vec<Found>> {
    let f: IDXGIFactory6 = CreateDXGIFactory1()?;
    let mut v = Vec::new();
    while let Ok(a) = f.EnumAdapterByGpuPreference::<IDXGIAdapter1>(v.len() as u32, DXGI_GPU_PREFERENCE_MINIMUM_POWER) {
        let d = a.GetDesc1()?;
        let mut drives = false;
        let mut k = 0;
        while let Ok(o) = a.EnumOutputs(k) {
            drives |= o.GetDesc().is_ok_and(|d| d.Monitor == mon);
            k += 1;
        }
        let end = d.Description.iter().position(|c| *c == 0).unwrap_or(d.Description.len());
        v.push(Found {
            adapter: a,
            name: String::from_utf16_lossy(&d.Description[..end]),
            traits: Traits { software: d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0, drives },
        });
    }
    Ok(v)
}

/// `AROOT_DEBUG=1`: which GPU drives which display, with the renderer's start. (How to measure what
/// a display on the other GPU costs is in ADR-040.)
pub(super) fn log_displays() {
    if !crate::util::debug() {
        return;
    }
    let wide = |s: &[u16]| crate::util::from_wide(s);
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            let mut on = Vec::new();
            while let Ok(o) = a.EnumOutputs(on.len() as u32) {
                on.push(o.GetDesc().map(|d| wide(&d.DeviceName).trim_start_matches(r"\\.\").to_string()).unwrap_or_default());
            }
            let what = if on.is_empty() { "no display".to_string() } else { on.join(", ") };
            crate::util::log(&format!("gpu {}: {} drives {what}", i - 1, wide(&d.Description)));
        }
    }
}

/// How the device is made. Drivers start threads of their own to prepare work ahead (20 of them here,
/// a good part of our CPU time); `AROOT_GPU_THREADS=0` asks them not to. A trial for developer
/// builds, to measure with: the work then falls to the UI thread, and Windows' documentation advises
/// against it for general use.
fn flags(no_threads: bool) -> D3D11_CREATE_DEVICE_FLAG {
    if no_threads {
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS
    } else {
        D3D11_CREATE_DEVICE_BGRA_SUPPORT
    }
}

fn no_threads() -> bool {
    let on = cfg!(aroot_dev) && std::env::var("AROOT_GPU_THREADS").is_ok_and(|v| v == "0");
    if on {
        crate::util::log("glass gpu: without the driver's own threads (AROOT_GPU_THREADS=0)");
    }
    on
}

/// The hardware device for glass on the primary monitor (where the Dock and the bar live).
pub(crate) unsafe fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
    if let Ok(list) = find(mon) {
        let traits: Vec<Traits> = list.iter().map(|f| f.traits).collect();
        for i in order(&traits) {
            if let Ok(d) = on_adapter(Some(&list[i].adapter)) {
                if crate::util::debug() {
                    crate::util::log(&format!("glass gpu: {} ({})", list[i].name, if traits[i].drives { "drives the monitor" } else { "minimum power" }));
                }
                return Ok(d);
            }
        }
    }
    on_adapter(None)
}

unsafe fn on_adapter(a: Option<&IDXGIAdapter1>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let a: Option<IDXGIAdapter> = a.map(|a| a.cast()).transpose()?;
    let (mut device, mut ctx) = (None, None);
    D3D11CreateDevice(
        a.as_ref(),
        // A chosen adapter goes with "unknown": its own driver.
        if a.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE },
        HMODULE::default(),
        flags(no_threads()),
        Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0]),
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        Some(&mut ctx),
    )?;
    Ok((some(device)?, some(ctx)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(software: bool, drives: bool) -> Traits {
        Traits { software, drives }
    }

    #[test]
    fn the_drivers_threads_stay_by_default() {
        assert_eq!(flags(false), D3D11_CREATE_DEVICE_BGRA_SUPPORT);
        assert_eq!(flags(true).0, D3D11_CREATE_DEVICE_BGRA_SUPPORT.0 | 8);
    }

    #[test]
    fn adapter_order() {
        // Laptop alone: the integrated GPU drives the panel.
        assert_eq!(order(&[t(false, true), t(false, false), t(true, false)]), [0, 1]);
        // External monitor on the discrete GPU: that one, the integrated GPU as the fallback.
        assert_eq!(order(&[t(false, false), t(false, true), t(true, false)]), [1, 0]);
        // Nobody claims the monitor (a virtual display): minimum power first.
        assert_eq!(order(&[t(false, false), t(false, false)]), [0, 1]);
        // Only the software renderer: none (the system's default is tried instead).
        assert!(order(&[t(true, true)]).is_empty());
        assert!(order(&[]).is_empty());
    }
}
