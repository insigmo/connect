//! Starts the parts of Windows that everything here needs.

use std::{cell::RefCell, marker::PhantomData, sync::OnceLock};

use windows::{
    Win32::{
        Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFStartup},
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
    },
    core::{Error, HRESULT, Result, w},
};

/// Has to be there while a thread uses objects of Windows.
struct Com(PhantomData<*const ()>);

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// Makes objects of Windows usable on this thread, until it ends.
pub(crate) fn start_com() {
    thread_local! {
        static COM: RefCell<Option<Com>> = const { RefCell::new(None) };
    }
    COM.with_borrow_mut(|com| {
        if com.is_none() {
            // It fails on a thread that uses them in another way already. Then they
            // are usable, and it is not up to us to stop that.
            let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            *com = result.is_ok().then_some(Com(PhantomData));
        }
    });
}

/// Starts Media Foundation, once for the whole process.
///
/// Some editions of Windows do not have it. The program loads its libraries only
/// when they are used, so that it runs there as well.
pub(crate) fn start_media() -> Result<()> {
    static STARTED: OnceLock<std::result::Result<(), HRESULT>> = OnceLock::new();
    start_com();
    let started = STARTED.get_or_init(|| {
        let start = || {
            for library in [w!("mfplat.dll"), w!("mfreadwrite.dll"), w!("mf.dll")] {
                // Stays loaded.
                unsafe { LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32)? };
            }
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
        };
        start().map_err(|error: Error| error.code())
    });
    started.map_err(Error::from_hresult)
}
