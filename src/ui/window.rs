//! Making our own windows: a class, a hidden popup, and the pair most surfaces are (the glass, and
//! above it the window with the content).

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::shell;
use crate::ui::gfx::arrow_cursor;

/// Register `name` with the arrow pointer and no background. Fails once the class exists: fine.
pub unsafe fn class(name: PCWSTR, style: WNDCLASS_STYLES, proc: WNDPROC) {
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style,
        lpfnWndProc: proc,
        hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
        hCursor: arrow_cursor(),
        lpszClassName: name,
        ..Default::default()
    };
    RegisterClassExW(&wc);
}

/// A popup of `class`, hidden, one pixel big until it is placed.
pub unsafe fn popup(ex: WINDOW_EX_STYLE, class: PCWSTR, title: &HSTRING, owner: Option<HWND>) -> Result<HWND> {
    CreateWindowExW(ex, class, title, WS_POPUP, 0, 0, 1, 1, owner, None, Some(GetModuleHandleW(None).unwrap_or_default().into()), None)
}

/// The glass (`bg`) and the layered window with the content above it, which it owns: (glass,
/// content), or neither. Both stay while Windows peeks at the desktop.
pub unsafe fn pair(class: PCWSTR, bg: (WINDOW_EX_STYLE, &HSTRING), fg: (WINDOW_EX_STYLE, &HSTRING)) -> Result<(HWND, HWND)> {
    let glass = popup(bg.0, class, bg.1, None)?;
    let content = popup(WS_EX_LAYERED | fg.0, class, fg.1, Some(glass)).inspect_err(|_| {
        let _ = DestroyWindow(glass);
    })?;
    shell::exclude_from_peek(glass);
    shell::exclude_from_peek(content);
    Ok((glass, content))
}
