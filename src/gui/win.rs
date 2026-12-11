//! The window with Win32 controls; openmodelicaup.manifest selects version 6
//! of the common controls, which have the look of the system.

use std::cell::Cell;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};

use anyhow::{Result, bail};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{COLOR_BTNFACE, CreateFontIndirectW, DeleteObject, HBRUSH, HFONT};
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemServices::SS_LEFT;
use windows_sys::Win32::UI::Controls::{
    ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, PBM_SETPOS, PBM_SETRANGE32,
    PROGRESS_CLASSW,
};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    SetProcessDpiAwarenessContext, SystemParametersInfoForDpi,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{App, BUTTONS, Button, TITLE, View, with_app};

const LIST: usize = 100;
const CHANNELS: usize = 101;
/// The ids of the buttons are BUTTON + their index in BUTTONS.
const BUTTON: usize = 200;
const WAKE: u32 = WM_APP;

#[derive(Clone, Copy)]
struct Controls {
    window: HWND,
    versions: HWND,
    list: HWND,
    channel: HWND,
    channels: HWND,
    buttons: [HWND; 4],
    progress: HWND,
    status: HWND,
}

thread_local! {
    static CONTROLS: Cell<Option<Controls>> = const { Cell::new(None) };
    static FONT: Cell<HFONT> = const { Cell::new(null_mut()) };
}

static WINDOW: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(null_mut());

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn send(w: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(w, msg, wparam, lparam) }
}

impl View for Controls {
    fn set_versions(&self, rows: &[String], selected: Option<usize>) {
        send(self.list, LB_RESETCONTENT, 0, 0);
        for row in rows {
            send(self.list, LB_ADDSTRING, 0, wide(row).as_ptr() as isize);
        }
        send(self.list, LB_SETCURSEL, selected.unwrap_or(usize::MAX), 0);
    }

    fn set_channels(&self, rows: &[String], selected: Option<usize>) {
        send(self.channels, CB_RESETCONTENT, 0, 0);
        for row in rows {
            send(self.channels, CB_ADDSTRING, 0, wide(row).as_ptr() as isize);
        }
        send(self.channels, CB_SETCURSEL, selected.unwrap_or(usize::MAX), 0);
    }

    fn selected_version(&self) -> Option<usize> {
        usize::try_from(send(self.list, LB_GETCURSEL, 0, 0)).ok()
    }

    fn selected_channel(&self) -> Option<usize> {
        usize::try_from(send(self.channels, CB_GETCURSEL, 0, 0)).ok()
    }

    fn enable(&self, button: Button, on: bool) {
        if let Some(i) = BUTTONS.iter().position(|(b, _)| *b == button) {
            unsafe { EnableWindow(self.buttons[i], on.into()) };
        }
    }

    fn set_status(&self, text: &str) {
        unsafe { SetWindowTextW(self.status, wide(text).as_ptr()) };
    }

    fn set_progress(&self, fraction: Option<f64>) {
        let shown = if fraction.is_some() { SW_SHOW } else { SW_HIDE };
        unsafe { ShowWindow(self.progress, shown) };
        send(
            self.progress,
            PBM_SETPOS,
            (fraction.unwrap_or(0.0) * 1000.0) as usize,
            0,
        );
    }
}

/// The font of message boxes at `dpi`, for all controls.
fn set_font(c: &Controls, dpi: u32) {
    let mut metrics: NONCLIENTMETRICSW = unsafe { std::mem::zeroed() };
    metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
    let size = metrics.cbSize;
    let ok = unsafe { SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, size, (&raw mut metrics).cast(), 0, dpi) };
    if ok == 0 {
        return;
    }
    let font = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };
    let all = [c.versions, c.list, c.channel, c.channels, c.progress, c.status];
    for w in all.iter().chain(&c.buttons) {
        send(*w, WM_SETFONT, font as usize, 1);
    }
    let old = FONT.replace(font);
    if !old.is_null() {
        unsafe { DeleteObject(old) };
    }
}

fn layout(c: &Controls) {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetClientRect(c.window, &mut rect) };
    let dpi = unsafe { GetDpiForWindow(c.window) }.max(96) as i32;
    let px = |n: i32| n * dpi / 96;
    let (w, h) = (rect.right, rect.bottom);
    let (margin, gap, line, button) = (px(12), px(8), px(20), px(28));
    let place = |control: HWND, x: i32, y: i32, width: i32, height: i32| unsafe {
        MoveWindow(control, x, y, width.max(0), height.max(0), 1);
    };
    let inner = w - 2 * margin;
    let below = button + gap + line + button + gap + px(16) + gap + 2 * line;
    let mut y = margin;
    place(c.versions, margin, y, inner, line);
    y += line;
    let list = (h - y - gap - below - margin).max(px(60));
    place(c.list, margin, y, inner, list);
    y += list + gap;
    let mut x = margin;
    for b in &c.buttons[1..] {
        place(*b, x, y, px(130), button);
        x += px(130) + gap;
    }
    y += button + gap;
    place(c.channel, margin, y, inner, line);
    y += line;
    let install = px(150);
    place(c.channels, margin, y + px(2), inner - install - gap, px(300));
    place(c.buttons[0], margin + inner - install, y, install, button);
    y += button + gap;
    place(c.progress, margin, y, inner, px(16));
    y += px(16) + gap;
    place(c.status, margin, y, inner, 2 * line);
}

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let controls = CONTROLS.get();
    match (msg, controls) {
        (WM_COMMAND, Some(c)) => {
            let (id, code) = (wparam & 0xffff, (wparam >> 16) as u32 & 0xffff);
            match id {
                LIST if code == LBN_SELCHANGE => drop(with_app(App::selection_changed)),
                CHANNELS if code == CBN_SELCHANGE => drop(with_app(App::selection_changed)),
                _ if code == BN_CLICKED && (BUTTON..BUTTON + BUTTONS.len()).contains(&id) => {
                    clicked(&c, BUTTONS[id - BUTTON].0)
                }
                _ => {}
            }
            0
        }
        (WM_SIZE, Some(c)) => {
            layout(&c);
            0
        }
        (WAKE, _) => {
            if with_app(App::wake_up).is_none() {
                unsafe { PostMessageW(window, WAKE, 0, 0) };
            }
            0
        }
        (WM_DPICHANGED, Some(c)) => {
            set_font(&c, (wparam & 0xffff) as u32);
            let r = unsafe { &*(lparam as *const RECT) };
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            unsafe {
                SetWindowPos(
                    window,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    flags,
                )
            };
            0
        }
        (WM_GETMINMAXINFO, _) => {
            let dpi = unsafe { GetDpiForWindow(window) }.max(96) as i32;
            let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
            info.ptMinTrackSize.x = 480 * dpi / 96;
            info.ptMinTrackSize.y = 400 * dpi / 96;
            0
        }
        (WM_DESTROY, _) => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}

fn clicked(c: &Controls, button: Button) {
    if button == Button::Remove {
        let Some(name) = with_app(|app| app.selected()).flatten() else {
            return;
        };
        let (text, title) = (wide(&format!("Remove {name}?")), wide(TITLE));
        let answer = unsafe { MessageBoxW(c.window, text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONQUESTION) };
        if answer != IDYES {
            return;
        }
    }
    with_app(|app| app.clicked(button));
}

fn wake() {
    unsafe { PostMessageW(WINDOW.load(Ordering::Relaxed), WAKE, 0, 0) };
}

/// Closes the console that Windows opened for this console program, when it
/// was started from a shortcut rather than from a console.
fn close_own_console() -> bool {
    let mut processes = [0u32; 2];
    unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 2) == 1 && FreeConsole() != 0 }
}

pub fn run(root: PathBuf, index: String) -> Result<()> {
    let detached = close_own_console();
    let result = show(root, index);
    if let Err(e) = &result
        && detached
    {
        let (text, title) = (wide(&format!("{e:#}")), wide(TITLE));
        unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
    }
    result
}

fn show(root: PathBuf, index: String) -> Result<()> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let classes = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS,
        };
        InitCommonControlsEx(&classes);
    }
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = wide("openmodelicaup");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        hIcon: unsafe { LoadIconW(null_mut(), IDI_APPLICATION) },
        hbrBackground: (COLOR_BTNFACE + 1) as isize as HBRUSH,
        lpszClassName: class.as_ptr(),
        ..unsafe { std::mem::zeroed() }
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        bail!("cannot register the window class: {}", std::io::Error::last_os_error());
    }
    let title = wide(TITLE);
    let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
    let window = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            null_mut(),
            null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if window.is_null() {
        bail!("cannot create the window: {}", std::io::Error::last_os_error());
    }
    WINDOW.store(window, Ordering::Relaxed);
    let child = |class: *const u16, text: &str, style: u32, ex: u32, id: usize| unsafe {
        CreateWindowExW(
            ex,
            class,
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            window,
            id as HMENU,
            instance,
            std::ptr::null(),
        )
    };
    let (button, listbox, combobox, stat) = (wide("BUTTON"), wide("LISTBOX"), wide("COMBOBOX"), wide("STATIC"));
    let tab = WS_TABSTOP;
    let list_style = tab | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32;
    let controls = Controls {
        window,
        versions: child(stat.as_ptr(), "Installed versions", SS_LEFT, 0, 0),
        list: child(listbox.as_ptr(), "", list_style, WS_EX_CLIENTEDGE, LIST),
        channel: child(stat.as_ptr(), "Channel", SS_LEFT, 0, 0),
        channels: child(
            combobox.as_ptr(),
            "",
            tab | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            0,
            CHANNELS,
        ),
        buttons: std::array::from_fn(|i| {
            child(button.as_ptr(), BUTTONS[i].1, tab | BS_PUSHBUTTON as u32, 0, BUTTON + i)
        }),
        progress: child(PROGRESS_CLASSW, "", 0, 0, 0),
        status: child(stat.as_ptr(), "", SS_LEFT, 0, 0),
    };
    send(controls.progress, PBM_SETRANGE32, 0, 1000);
    CONTROLS.set(Some(controls));
    let dpi = unsafe { GetDpiForWindow(window) }.max(96);
    set_font(&controls, dpi);
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (560 * dpi / 96) as i32,
        bottom: (460 * dpi / 96) as i32,
    };
    unsafe {
        AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi);
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        SetWindowPos(
            window,
            null_mut(),
            0,
            0,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE,
        );
    }
    layout(&controls);
    controls.set_progress(None);
    App::install(Box::new(controls), root, index, wake);
    unsafe {
        ShowWindow(window, SW_SHOW);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(window, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}
