//! Windows dialogs. The program that uses them needs a manifest that asks for
//! version 6 of the common controls.

use crate::{os_error, wide};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, S_FALSE, S_OK, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOG_COMMON_BUTTON_FLAGS, TASKDIALOG_NOTIFICATIONS, TASKDIALOGCONFIG,
    TD_ERROR_ICON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER,
    TDF_SHOW_MARQUEE_PROGRESS_BAR, TDF_SIZE_TO_CONTENT, TDF_VERIFICATION_FLAG_CHECKED,
    TDM_CLICK_BUTTON, TDM_SET_PROGRESS_BAR_MARQUEE, TDN_BUTTON_CLICKED, TDN_CREATED, TDN_TIMER,
    TaskDialogIndirect,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{BOOL, HRESULT, PCWSTR};

#[derive(Clone, Copy, Default)]
pub struct Dialog<'a> {
    pub title: &'a str,
    pub heading: &'a str,
    pub text: &'a str,
    /// Button that accepts.
    pub accept: &'a str,
    /// Button that cancels, if cancelling is possible.
    pub cancel: Option<&'a str>,
    /// Checkbox and whether it starts checked.
    pub check: Option<(&'a str, bool)>,
    pub error: bool,
}

const ACCEPT: i32 = 100;
/// The same one the Esc key sends (`IDCANCEL`).
const CANCEL: i32 = 2;

impl Dialog<'_> {
    /// Waits for the answer. On accept, returns whether the box is checked.
    pub fn ask(&self) -> io::Result<Option<bool>> {
        self.show(None)
    }

    /// Shows the dialog with no useful buttons while `work` lasts.
    pub fn during<T: Send>(&self, work: impl FnOnce() -> T + Send) -> std::thread::Result<T> {
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            let job = s.spawn(|| {
                // Also marked if it fails: the dialog must always close.
                struct Mark<'a>(&'a AtomicBool);
                impl Drop for Mark<'_> {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Release);
                    }
                }
                let _mark = Mark(&done);
                work()
            });
            // Without a dialog, the work is done all the same.
            let _ = self.show(Some(&done));
            job.join()
        })
    }

    fn show(&self, done: Option<&AtomicBool>) -> io::Result<Option<bool>> {
        let [title, heading, text, accept] =
            [self.title, self.heading, self.text, self.accept].map(wide);
        let cancel = self.cancel.map(wide);
        let check = self.check.map(|(t, _)| wide(t));
        let button = |id, text: &Vec<u16>| TASKDIALOG_BUTTON {
            nButtonID: id,
            pszButtonText: PCWSTR(text.as_ptr()),
        };
        let mut buttons = vec![button(ACCEPT, &accept)];
        buttons.extend(cancel.as_ref().map(|c| button(CANCEL, c)));

        let mut flags = TDF_SIZE_TO_CONTENT.0;
        if self.cancel.is_some() || done.is_none() {
            flags |= TDF_ALLOW_DIALOG_CANCELLATION.0;
        }
        if self.check.is_some_and(|(_, on)| on) {
            flags |= TDF_VERIFICATION_FLAG_CHECKED.0;
        }
        let mut c = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            dwCommonButtons: TASKDIALOG_COMMON_BUTTON_FLAGS(0),
            pszWindowTitle: PCWSTR(title.as_ptr()),
            pszMainInstruction: PCWSTR(heading.as_ptr()),
            pszContent: PCWSTR(text.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: ACCEPT,
            pszVerificationText: check
                .as_ref()
                .map_or(PCWSTR::null(), |c| PCWSTR(c.as_ptr())),
            ..Default::default()
        };
        // SAFETY: with no name, returns the program itself. The first icon, if there
        // is one, is loaded and freed by the dialog.
        c.hInstance = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .unwrap_or_default()
            .into();
        c.Anonymous1.pszMainIcon = if self.error {
            TD_ERROR_ICON
        } else {
            PCWSTR(1 as _)
        };
        if let Some(done) = done {
            flags |= TDF_SHOW_MARQUEE_PROGRESS_BAR.0 | TDF_CALLBACK_TIMER.0;
            c.pfCallback = Some(progress);
            c.lpCallbackData = std::ptr::from_ref(done) as isize;
        }
        c.dwFlags.0 = flags;
        let (mut chosen, mut checked) = (0, BOOL(0));
        // SAFETY: the texts, the buttons and `done` live until the dialog closes,
        // which is when the call returns.
        unsafe { TaskDialogIndirect(&c, Some(&mut chosen), None, Some(&mut checked)) }
            .map_err(os_error)?;
        // A notice without "Cancel" counts as read however it is closed.
        let accepted = chosen == ACCEPT || self.cancel.is_none();
        Ok(accepted.then_some(checked.as_bool()))
    }
}

/// Moves the bar and closes the dialog when the work finishes.
///
/// # Safety
/// `data` points to the `AtomicBool` that `show` keeps alive while there is a dialog.
unsafe extern "system" fn progress(
    w: HWND,
    message: u32,
    _: WPARAM,
    _: LPARAM,
    data: isize,
) -> HRESULT {
    // SAFETY: `show` guarantees it.
    let done = unsafe { &*(data as *const AtomicBool) }.load(Ordering::Acquire);
    let post = |m: i32, a: usize, b: isize| {
        // SAFETY: messages without pointers to the window that is calling us.
        let _ = unsafe { PostMessageW(Some(w), m as u32, WPARAM(a), LPARAM(b)) };
    };
    match TASKDIALOG_NOTIFICATIONS(message as _) {
        TDN_CREATED => post(TDM_SET_PROGRESS_BAR_MARQUEE.0 as _, 1, 0),
        TDN_TIMER if done => post(TDM_CLICK_BUTTON.0 as _, ACCEPT as usize, 0),
        // It cannot be closed yet.
        TDN_BUTTON_CLICKED if !done => return S_FALSE,
        _ => {}
    }
    S_OK
}
