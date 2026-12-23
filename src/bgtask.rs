//! aroot_bgtask.dll: the background task of Aroot's identity package (vault: Notification
//! Takeover). Windows runs it in the package's own background host (backgroundTaskHost.exe,
//! with Aroot's identity, no other process) every time a toast is added or removed
//! (`UserNotificationChangedTrigger`). Desktop processes get no live `NotificationChanged`
//! event and a Win32 COM task may only use time triggers, so this one in-process WinRT class is
//! the only event-driven way in. All it does is wake the helper (`aroot-notify.exe`), which
//! reads the toasts itself; with no helper running it does nothing.

#![allow(clippy::missing_safety_doc)]

use std::ffi::c_void;
use std::mem::ManuallyDrop;

use windows::core::*;
use windows::ApplicationModel::Background::{IBackgroundTask, IBackgroundTask_Impl, IBackgroundTaskInstance};
use windows::Win32::Foundation::*;
use windows::Win32::System::WinRT::{IActivationFactory, IActivationFactory_Impl};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, PostMessageW, HWND_MESSAGE};

#[path = "system/toast_wire.rs"]
#[allow(dead_code)]
mod wire;

#[implement(IBackgroundTask)]
struct Task;

impl IBackgroundTask_Impl for Task_Impl {
    fn Run(&self, _instance: Ref<'_, IBackgroundTaskInstance>) -> Result<()> {
        unsafe {
            // (Every one: a helper that is on its way out may still have its window.)
            let class = HSTRING::from(wire::HELPER_CLASS);
            let mut last = None;
            while let Ok(h) = FindWindowExW(Some(HWND_MESSAGE), last, &class, None) {
                let _ = PostMessageW(Some(h), wire::WM_HELPER_SYNC, WPARAM(0), LPARAM(0));
                last = Some(h);
            }
        }
        Ok(())
    }
}

#[implement(IActivationFactory)]
struct Factory;

impl IActivationFactory_Impl for Factory_Impl {
    fn ActivateInstance(&self) -> Result<IInspectable> {
        Ok(Task.into())
    }
}

/// WinRT's entry: the factory of `Aroot.NotificationTask`, nothing else.
#[no_mangle]
pub unsafe extern "system" fn DllGetActivationFactory(id: ManuallyDrop<HSTRING>, factory: *mut *mut c_void) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    *factory = std::ptr::null_mut();
    if *id != wire::TASK_CLASS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let f: IActivationFactory = Factory.into();
    *factory = f.into_raw();
    S_OK
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}
