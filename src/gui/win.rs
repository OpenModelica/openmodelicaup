//! The window with Win32 controls; openmodelicaup.manifest selects version 6
//! of the common controls, which have the look of the system.

use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};

use anyhow::{Result, bail};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, MAX_PATH, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    COLOR_BTNFACE, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT,
    CreateFontIndirectW, CreatePen, CreateSolidBrush, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DeleteObject, DrawFocusRect, DrawTextW, FW_BOLD, FillRect, GetSysColor, GetSysColorBrush, HBRUSH, HDC, HFONT,
    PS_SOLID, Polygon, Polyline, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemServices::SS_LEFT;
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, EM_SETCUEBANNER, ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
    InitCommonControlsEx, MEASUREITEMSTRUCT, ODS_COMBOBOXEDIT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, ODT_COMBOBOX,
    PBM_SETPOS, PBM_SETRANGE32, PROGRESS_CLASSW,
};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    SetProcessDpiAwarenessContext, SystemParametersInfoForDpi,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::Shell::{
    BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{App, BUTTONS, Button, Config, Field, Mark, TITLE, View, with_app};

const LIST: usize = 100;
const CHANNELS: usize = 101;
const PROGRAMS: usize = 102;
const BUILDS: usize = 103;
const CLI: usize = 104;
/// The ids of the buttons are BUTTON + their index in BUTTONS.
const BUTTON: usize = 200;
const WAKE: u32 = WM_APP;

#[derive(Clone, Copy)]
struct Controls {
    window: HWND,
    current: HWND,
    versions: HWND,
    list: HWND,
    programs_label: HWND,
    programs: HWND,
    channel: HWND,
    channels: HWND,
    builds: HWND,
    cli: HWND,
    buttons: [HWND; 5],
    progress: HWND,
    status: HWND,
}

thread_local! {
    static CONTROLS: Cell<Option<Controls>> = const { Cell::new(None) };
    /// The font of the controls, of the current version above the lists, and of
    /// the current version in the list.
    static FONTS: Cell<[HFONT; 3]> = const { Cell::new([null_mut(); 3]) };
    static ROWS: RefCell<Rows> = RefCell::default();
}

static WINDOW: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(null_mut());

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn send(w: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(w, msg, wparam, lparam) }
}

/// What the owner-drawn lists show.
#[derive(Default)]
struct Rows {
    versions: Vec<String>,
    current: Option<usize>,
    /// The programs and their icons, which this program destroys.
    programs: Vec<(String, HICON)>,
    /// The rows of the channels and of the builds.
    combos: [Vec<(String, Mark)>; 2],
}

/// The height of a row of the combo boxes.
const COMBO_ROW: i32 = 20;
const GREEN: u32 = 0x0069_a226;
const GOLD: u32 = 0x000a_a5e5;

/// The height of a row of the lists.
const ROW: i32 = 26;
/// The size of an icon in the list of programs.
const ICON: i32 = 20;

fn dpi(window: HWND) -> i32 {
    unsafe { GetDpiForWindow(window) }.max(96) as i32
}

fn exe_icon(program: &std::path::Path, size: i32) -> HICON {
    let mut icon = null_mut();
    let path = wide(&program.to_string_lossy());
    unsafe { PrivateExtractIconsW(path.as_ptr(), 0, size, size, &mut icon, null_mut(), 1, 0) };
    icon
}

/// A filled polygon in `fill` with an outline in `line`.
fn polygon(hdc: HDC, points: &[POINT], fill: u32, line: u32) {
    unsafe {
        let (brush, pen) = (CreateSolidBrush(fill), CreatePen(PS_SOLID, 1, line));
        let (old_brush, old_pen) = (SelectObject(hdc, brush), SelectObject(hdc, pen));
        Polygon(hdc, points.as_ptr(), points.len() as i32);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }
}

/// A green check mark in the square of side `s` at (x, y).
fn check(hdc: HDC, x: i32, y: i32, s: i32) {
    let points = [
        POINT { x, y: y + s / 2 },
        POINT {
            x: x + s * 2 / 5,
            y: y + s * 9 / 10,
        },
        POINT {
            x: x + s,
            y: y + s / 10,
        },
    ];
    unsafe {
        let pen = CreatePen(PS_SOLID, (s / 5).max(2), GREEN);
        let old = SelectObject(hdc, pen);
        Polyline(hdc, points.as_ptr(), points.len() as i32);
        SelectObject(hdc, old);
        DeleteObject(pen);
    }
}

/// A yellow warning triangle with an exclamation mark in the square of side
/// `s` at (x, y).
fn warning(hdc: HDC, x: i32, y: i32, s: i32) {
    let triangle = [
        POINT { x: x + s / 2, y },
        POINT { x: x + s, y: y + s },
        POINT { x, y: y + s },
    ];
    polygon(hdc, &triangle, GOLD, 0x000b_86b8);
    let w = (s / 8).max(1);
    let bar = |top: i32, bottom: i32| RECT {
        left: x + s / 2 - w / 2,
        top: y + top,
        right: x + s / 2 - w / 2 + w,
        bottom: y + bottom,
    };
    unsafe {
        let dark = CreateSolidBrush(0x0020_2020);
        FillRect(hdc, &bar(s * 3 / 10, s * 7 / 10), dark);
        FillRect(hdc, &bar(s * 4 / 5, s * 4 / 5 + w), dark);
        DeleteObject(dark);
    }
}

fn draw_combo(c: &Controls, d: &DRAWITEMSTRUCT) {
    if d.itemID == u32::MAX {
        return;
    }
    let px = |n: i32| n * dpi(c.window) / 96;
    let selected = d.itemState & ODS_SELECTED != 0;
    let disabled = d.itemState & ODS_DISABLED != 0;
    let fore = match (selected, disabled) {
        (_, true) => COLOR_GRAYTEXT,
        (true, false) => COLOR_HIGHLIGHTTEXT,
        (false, false) => COLOR_WINDOWTEXT,
    };
    unsafe {
        // The theme draws the background of the closed box.
        if selected && !disabled {
            FillRect(d.hDC, &d.rcItem, GetSysColorBrush(COLOR_HIGHLIGHT));
        } else if d.itemState & ODS_COMBOBOXEDIT == 0 {
            FillRect(d.hDC, &d.rcItem, GetSysColorBrush(COLOR_WINDOW));
        }
        SetBkMode(d.hDC, TRANSPARENT as i32);
        SetTextColor(d.hDC, GetSysColor(fore));
    }
    let k = usize::from(d.CtlID as usize == BUILDS);
    let (name, mark) =
        (ROWS.with_borrow(|r| r.combos[k].get(d.itemID as usize).cloned())).unwrap_or((String::new(), Mark::None));
    let (size, left) = (px(12), d.rcItem.left + px(4));
    let top = (d.rcItem.top + d.rcItem.bottom - size) / 2;
    match mark {
        Mark::Check => check(d.hDC, left, top, size),
        Mark::Warning => warning(d.hDC, left, top, size),
        Mark::None => {}
    }
    let mut rect = RECT {
        left: left + size + px(6),
        ..d.rcItem
    };
    let flags = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
    unsafe { DrawTextW(d.hDC, wide(&name).as_ptr(), -1, &mut rect, flags) };
}

/// A five-pointed star of radius `r` around (x, y), in gold.
fn star(hdc: HDC, x: i32, y: i32, r: i32) {
    let points: Vec<POINT> = (0..10)
        .map(|k| {
            let angle = (k as f64 * 36.0 - 90.0).to_radians();
            let radius = if k % 2 == 0 { r as f64 } else { r as f64 * 0.45 };
            POINT {
                x: x + (radius * angle.cos()).round() as i32,
                y: y + (radius * angle.sin()).round() as i32,
            }
        })
        .collect();
    polygon(hdc, &points, GOLD, GOLD);
}

fn draw(c: &Controls, d: &DRAWITEMSTRUCT) {
    if d.itemID == u32::MAX {
        return;
    }
    let (i, dpi) = (d.itemID as usize, dpi(c.window));
    let px = |n: i32| n * dpi / 96;
    let selected = d.itemState & ODS_SELECTED != 0;
    let (back, fore) = if selected {
        (COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT)
    } else {
        (COLOR_WINDOW, COLOR_WINDOWTEXT)
    };
    let (left, middle) = (d.rcItem.left + px(4), (d.rcItem.top + d.rcItem.bottom) / 2);
    let mut font = FONTS.get()[0];
    unsafe {
        FillRect(d.hDC, &d.rcItem, GetSysColorBrush(back));
        SetBkMode(d.hDC, TRANSPARENT as i32);
        SetTextColor(d.hDC, GetSysColor(fore));
    }
    let name = ROWS.with_borrow(|rows| {
        if d.CtlID as usize == LIST {
            if rows.current == Some(i) {
                star(d.hDC, left + px(ICON) / 2, middle, px(8));
                font = FONTS.get()[2];
            }
            rows.versions.get(i).cloned()
        } else {
            let (name, icon) = rows.programs.get(i)?;
            let icon = if icon.is_null() {
                unsafe { LoadIconW(null_mut(), IDI_APPLICATION) }
            } else {
                *icon
            };
            let size = px(ICON);
            unsafe {
                DrawIconEx(
                    d.hDC,
                    left,
                    middle - size / 2,
                    icon,
                    size,
                    size,
                    0,
                    null_mut(),
                    DI_NORMAL,
                )
            };
            Some(name.clone())
        }
    });
    let mut rect = RECT {
        left: left + px(ICON) + px(6),
        ..d.rcItem
    };
    unsafe {
        let old = SelectObject(d.hDC, font);
        let flags = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
        DrawTextW(d.hDC, wide(&name.unwrap_or_default()).as_ptr(), -1, &mut rect, flags);
        SelectObject(d.hDC, old);
        if d.itemState & ODS_FOCUS != 0 {
            DrawFocusRect(d.hDC, &d.rcItem);
        }
    }
}

fn fill_combo(combo: HWND, rows: &[(String, Mark)], selected: Option<usize>) {
    send(combo, CB_RESETCONTENT, 0, 0);
    for (row, _) in rows {
        send(combo, CB_ADDSTRING, 0, wide(row).as_ptr() as isize);
    }
    send(combo, CB_SETCURSEL, selected.unwrap_or(usize::MAX), 0);
}

fn fill(list: HWND, rows: &[String], selected: Option<usize>) {
    send(list, LB_RESETCONTENT, 0, 0);
    for row in rows {
        send(list, LB_ADDSTRING, 0, wide(row).as_ptr() as isize);
    }
    send(list, LB_SETCURSEL, selected.unwrap_or(usize::MAX), 0);
}

impl View for Controls {
    fn set_current(&self, text: &str) {
        unsafe { SetWindowTextW(self.current, wide(text).as_ptr()) };
    }

    fn set_versions(&self, rows: &[String], current: Option<usize>, selected: Option<usize>) {
        ROWS.with_borrow_mut(|r| {
            r.versions = rows.to_vec();
            r.current = current;
        });
        fill(self.list, rows, selected);
    }

    fn set_programs(&self, programs: &[crate::menu::Entry]) {
        let size = ICON * dpi(self.window) / 96;
        let icons: Vec<(String, HICON)> = (programs.iter())
            .map(|p| (p.name.clone(), exe_icon(&p.program, size)))
            .collect();
        let names: Vec<String> = icons.iter().map(|(n, _)| n.clone()).collect();
        for (_, icon) in ROWS.with_borrow_mut(|r| std::mem::replace(&mut r.programs, icons)) {
            if !icon.is_null() {
                unsafe { DestroyIcon(icon) };
            }
        }
        fill(self.programs, &names, None);
    }

    fn selected_program(&self) -> Option<usize> {
        usize::try_from(send(self.programs, LB_GETCURSEL, 0, 0)).ok()
    }

    fn set_channels(&self, rows: &[(String, Mark)], selected: Option<usize>) {
        ROWS.with_borrow_mut(|r| r.combos[0] = rows.to_vec());
        fill_combo(self.channels, rows, selected);
    }

    fn set_builds(&self, rows: &[(String, Mark)], selected: Option<usize>) {
        ROWS.with_borrow_mut(|r| r.combos[1] = rows.to_vec());
        fill_combo(self.builds, rows, selected);
        unsafe { EnableWindow(self.builds, (rows.len() > 1).into()) };
    }

    fn set_cli(&self, checked: bool, enabled: bool) {
        send(self.cli, BM_SETCHECK, usize::from(checked), 0);
        unsafe { EnableWindow(self.cli, enabled.into()) };
    }

    fn cli(&self) -> bool {
        send(self.cli, BM_GETCHECK, 0, 0) == 1
    }

    fn selected_build(&self) -> Option<usize> {
        usize::try_from(send(self.builds, CB_GETCURSEL, 0, 0)).ok()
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

/// The font of message boxes at `dpi` for all controls, in bold and larger
/// for the current version.
fn set_font(c: &Controls, dpi: u32) {
    let mut metrics: NONCLIENTMETRICSW = unsafe { std::mem::zeroed() };
    metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
    let size = metrics.cbSize;
    let ok = unsafe { SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, size, (&raw mut metrics).cast(), 0, dpi) };
    if ok == 0 {
        return;
    }
    let font = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };
    let mut bold = metrics.lfMessageFont;
    bold.lfWeight = FW_BOLD as i32;
    let row = unsafe { CreateFontIndirectW(&bold) };
    bold.lfHeight = bold.lfHeight * 5 / 4;
    let bold = unsafe { CreateFontIndirectW(&bold) };
    let all = [
        c.versions,
        c.list,
        c.programs_label,
        c.programs,
        c.channel,
        c.cli,
        c.channels,
        c.builds,
        c.progress,
        c.status,
    ];
    for w in all.iter().chain(&c.buttons) {
        send(*w, WM_SETFONT, font as usize, 1);
    }
    send(c.current, WM_SETFONT, bold as usize, 1);
    for list in [c.list, c.programs] {
        send(list, LB_SETITEMHEIGHT, 0, (ROW * dpi as i32 / 96) as isize);
    }
    for old in FONTS.replace([font, bold, row]) {
        if !old.is_null() {
            unsafe { DeleteObject(old) };
        }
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
    let (right, below) = (px(180), button + gap + line + button + gap + px(16) + gap + 2 * line);
    let (left, x2) = (inner - right - gap, margin + inner - right);
    let mut y = margin;
    place(c.current, margin, y, inner - px(110) - gap, px(26));
    place(c.buttons[4], margin + inner - px(110), y, px(110), button);
    y += px(26) + gap;
    place(c.versions, margin, y, left, line);
    place(c.programs_label, x2, y, right, line);
    y += line;
    let list = (h - y - gap - below - margin).max(px(60));
    place(c.list, margin, y, left, list);
    place(c.programs, x2, y, right, list);
    y += list + gap;
    place(c.buttons[1], margin, y, px(130), button);
    place(c.buttons[2], margin + px(130) + gap, y, px(130), button);
    place(c.buttons[3], x2, y, right, button);
    y += button + gap;
    place(c.channel, margin, y, inner - px(200), line);
    place(c.cli, margin + inner - px(200), y - px(2), px(200), line + px(4));
    y += line;
    let install = px(150);
    let channels = px(140);
    place(c.channels, margin, y + px(2), channels, px(300));
    place(
        c.builds,
        margin + channels + gap,
        y + px(2),
        inner - channels - install - 2 * gap,
        px(300),
    );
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
                LIST | PROGRAMS if code == LBN_SELCHANGE => drop(with_app(App::selection_changed)),
                PROGRAMS if code == LBN_DBLCLK => clicked(&c, Button::Start),
                CHANNELS | BUILDS if code == CBN_SELCHANGE => drop(with_app(App::selection_changed)),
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
        (WM_MEASUREITEM, _) => {
            let item = unsafe { &mut *(lparam as *mut MEASUREITEMSTRUCT) };
            let row = if item.CtlType == ODT_COMBOBOX { COMBO_ROW } else { ROW };
            item.itemHeight = (row * dpi(window) / 96) as u32;
            1
        }
        (WM_DRAWITEM, Some(c)) => {
            let item = unsafe { &*(lparam as *const DRAWITEMSTRUCT) };
            if item.CtlType == ODT_COMBOBOX {
                draw_combo(&c, item);
            } else {
                draw(&c, item);
            }
            1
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
            info.ptMinTrackSize.x = 560 * dpi / 96;
            info.ptMinTrackSize.y = 420 * dpi / 96;
            0
        }
        (WM_DESTROY, _) => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}

/// The ids of the fields of the settings dialog are EDITS + their index.
const EDITS: usize = 300;
const CHOOSE: usize = 310;
const SETTINGS_CLASS: &str = "openmodelicaup settings";

thread_local! {
    /// Whether the settings dialog closed with Save; None while it is open.
    static SAVED: Cell<Option<bool>> = const { Cell::new(None) };
}

unsafe extern "system" fn settings_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            match (wparam & 0xffff) as i32 {
                IDOK => SAVED.set(Some(true)),
                IDCANCEL => SAVED.set(Some(false)),
                id if id as usize == CHOOSE => choose_root(window),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            SAVED.set(Some(false));
            0
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}

fn window_text(w: HWND) -> String {
    let mut buffer = vec![0u16; unsafe { GetWindowTextLengthW(w) } as usize + 1];
    let n = unsafe { GetWindowTextW(w, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..n.max(0) as usize])
}

fn choose_root(dialog: HWND) {
    let title = wide("Root directory");
    let mut name = vec![0u16; MAX_PATH as usize];
    let info = BROWSEINFOW {
        hwndOwner: dialog,
        pidlRoot: null_mut(),
        pszDisplayName: name.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    unsafe {
        let item = SHBrowseForFolderW(&info);
        if item.is_null() {
            return;
        }
        let mut path = vec![0u16; MAX_PATH as usize];
        if SHGetPathFromIDListW(item, path.as_mut_ptr()) != 0 {
            SetWindowTextW(GetDlgItem(dialog, EDITS as i32), path.as_ptr());
        }
        CoTaskMemFree(item.cast());
    }
}

/// The values that the user saves in the settings dialog; the first field
/// is a directory.
fn settings_dialog(owner: HWND, fields: &[Field; 3]) -> Option<[String; 3]> {
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = wide(SETTINGS_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(settings_proc),
        hInstance: instance,
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        hbrBackground: (COLOR_BTNFACE + 1) as isize as HBRUSH,
        lpszClassName: class.as_ptr(),
        ..unsafe { std::mem::zeroed() }
    };
    unsafe { RegisterClassExW(&wc) };
    let px = |n: i32| n * dpi(owner) / 96;
    let (width, height) = (px(600), px(280));
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetWindowRect(owner, &mut frame) };
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
    let dialog = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class.as_ptr(),
            wide("Settings").as_ptr(),
            style,
            frame.left + (frame.right - frame.left - width) / 2,
            frame.top + (frame.bottom - frame.top - height) / 2,
            width,
            height,
            owner,
            null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if dialog.is_null() {
        return None;
    }
    let font = FONTS.get()[0];
    let child = |class: &str, text: &str, style: u32, ex: u32, id: usize, rect: (i32, i32, i32, i32)| unsafe {
        let w = CreateWindowExW(
            ex,
            wide(class).as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            rect.0,
            rect.1,
            rect.2,
            rect.3,
            dialog,
            id as HMENU,
            instance,
            std::ptr::null(),
        );
        send(w, WM_SETFONT, font as usize, 1);
        w
    };
    let (margin, label, line, edit) = (px(12), px(110), px(20), px(24));
    let inner = width - 2 * margin - px(16);
    let (choose, field) = (px(90), inner - label - px(8));
    let row = |y: i32, f: &Field, id: usize, w: i32| {
        child("STATIC", f.name, SS_LEFT, 0, 0, (margin, y + px(3), label, line));
        let value = if f.fixed.is_some() { &f.default } else { &f.value };
        let style = WS_TABSTOP | ES_AUTOHSCROLL as u32;
        let e = child(
            "EDIT",
            value,
            style,
            WS_EX_CLIENTEDGE,
            id,
            (margin + label + px(8), y, w, edit),
        );
        send(e, EM_SETCUEBANNER, 1, wide(&f.default).as_ptr() as isize);
        if let Some(from) = f.fixed {
            unsafe { EnableWindow(e, 0) };
            let note = format!("Set by {from}, which decides before the settings file");
            child(
                "STATIC",
                &note,
                SS_LEFT,
                0,
                0,
                (margin + label + px(8), y + edit + px(2), w, line),
            );
        }
        e
    };
    let root_edit = row(margin, &fields[0], EDITS, field - choose - px(8));
    let button_style = WS_TABSTOP | BS_PUSHBUTTON as u32;
    let chooser = child(
        "BUTTON",
        "Choose…",
        button_style,
        0,
        CHOOSE,
        (margin + inner - choose, margin, choose, edit),
    );
    if fields[0].fixed.is_some() {
        unsafe { EnableWindow(chooser, 0) };
    }
    let mut y = margin;
    for (i, f) in fields.iter().enumerate().skip(1) {
        y += edit + line + px(10);
        row(y, f, EDITS + i, field);
    }
    let y = y + edit + line + px(10);
    let note = "An empty field uses the default, which it shows in grey.";
    child("STATIC", note, SS_LEFT, 0, 0, (margin, y, inner, line));
    let (bw, bh) = (px(90), px(28));
    let by = y + line + px(10);
    child(
        "BUTTON",
        "Save",
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        0,
        IDOK as usize,
        (margin + inner - 2 * bw - px(8), by, bw, bh),
    );
    child(
        "BUTTON",
        "Cancel",
        button_style,
        0,
        IDCANCEL as usize,
        (margin + inner - bw, by, bw, bh),
    );
    SAVED.set(None);
    unsafe {
        EnableWindow(owner, 0);
        ShowWindow(dialog, SW_SHOW);
        SetFocus(root_edit);
        let mut msg: MSG = std::mem::zeroed();
        while SAVED.get().is_none() {
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(msg.wParam as i32);
                SAVED.set(Some(false));
                break;
            }
            if IsDialogMessageW(dialog, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    let out = (SAVED.get() == Some(true))
        .then(|| std::array::from_fn(|i| window_text(unsafe { GetDlgItem(dialog, (EDITS + i) as i32) })));
    unsafe {
        EnableWindow(owner, 1);
        DestroyWindow(dialog);
        SetForegroundWindow(owner);
    }
    out
}

fn clicked(c: &Controls, button: Button) {
    if button == Button::Settings {
        let Some(fields) = with_app(|app| app.settings()).flatten() else {
            return;
        };
        if let Some(values) = settings_dialog(c.window, &fields) {
            with_app(|app| app.save_settings(&values));
        }
        return;
    }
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

pub fn run(config: Config) -> Result<()> {
    let detached = close_own_console();
    let result = show(config);
    if let Err(e) = &result
        && detached
    {
        let (text, title) = (wide(&format!("{e:#}")), wide(TITLE));
        unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
    }
    result
}

fn show(config: Config) -> Result<()> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let classes = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS,
        };
        InitCommonControlsEx(&classes);
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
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
    let list_style =
        tab | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32;
    let controls = Controls {
        window,
        current: child(stat.as_ptr(), "", SS_LEFT, 0, 0),
        versions: child(stat.as_ptr(), "Installed versions", SS_LEFT, 0, 0),
        list: child(listbox.as_ptr(), "", list_style, WS_EX_CLIENTEDGE, LIST),
        programs_label: child(stat.as_ptr(), "Programs", SS_LEFT, 0, 0),
        programs: child(listbox.as_ptr(), "", list_style, WS_EX_CLIENTEDGE, PROGRAMS),
        channel: child(stat.as_ptr(), "Channel and build", SS_LEFT, 0, 0),
        cli: child(
            button.as_ptr(),
            "Command-line tools only",
            tab | BS_AUTOCHECKBOX as u32,
            0,
            CLI,
        ),
        channels: child(
            combobox.as_ptr(),
            "",
            tab | WS_VSCROLL | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
            0,
            CHANNELS,
        ),
        builds: child(
            combobox.as_ptr(),
            "",
            tab | WS_VSCROLL | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
            0,
            BUILDS,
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
        right: (640 * dpi / 96) as i32,
        bottom: (480 * dpi / 96) as i32,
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
    App::install(Box::new(controls), config, wake);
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
