//! The window with GTK 3, which is loaded when gui starts: the program must
//! also run where GTK is not installed.

use std::ffi::{CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};

use super::{App, BUTTONS, Button, TITLE, View, with_app};

type W = *mut c_void;
type Callback = unsafe extern "C" fn();

macro_rules! functions {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Gtk {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            gtk_message_dialog_new: unsafe extern "C" fn(W, c_int, c_int, c_int, *const c_char, ...) -> W,
        }

        impl Gtk {
            fn load(lib: &libloading::Library) -> Result<Gtk, libloading::Error> {
                unsafe {
                    Ok(Gtk {
                        $($name: *lib.get(concat!(stringify!($name), "\0").as_bytes())?,)*
                        gtk_message_dialog_new: *lib.get(b"gtk_message_dialog_new\0")?,
                    })
                }
            }
        }
    };
}

functions! {
    g_set_prgname: fn(*const c_char);
    g_idle_add: fn(unsafe extern "C" fn(*mut c_void) -> c_int, *mut c_void) -> c_uint;
    g_signal_connect_data: fn(W, *const c_char, Callback, *mut c_void, *mut c_void, c_int) -> c_ulong;
    gtk_init_check: fn(*mut c_int, *mut c_void) -> c_int;
    gdk_set_allowed_backends: fn(*const c_char);
    gtk_main: fn();
    gtk_main_quit: fn();
    gtk_window_new: fn(c_int) -> W;
    gtk_window_set_title: fn(W, *const c_char);
    gtk_window_set_default_size: fn(W, c_int, c_int);
    gtk_window_set_icon_name: fn(W, *const c_char);
    gtk_container_add: fn(W, W);
    gtk_container_set_border_width: fn(W, c_uint);
    gtk_box_new: fn(c_int, c_int) -> W;
    gtk_box_pack_start: fn(W, W, c_int, c_int, c_uint);
    gtk_scrolled_window_new: fn(W, W) -> W;
    gtk_scrolled_window_set_shadow_type: fn(W, c_int);
    gtk_list_box_new: fn() -> W;
    gtk_list_box_insert: fn(W, W, c_int);
    gtk_list_box_get_selected_row: fn(W) -> W;
    gtk_list_box_get_row_at_index: fn(W, c_int) -> W;
    gtk_list_box_row_get_index: fn(W) -> c_int;
    gtk_list_box_select_row: fn(W, W);
    gtk_label_new: fn(*const c_char) -> W;
    gtk_label_set_text: fn(W, *const c_char);
    gtk_label_set_xalign: fn(W, f32);
    gtk_label_set_line_wrap: fn(W, c_int);
    gtk_label_set_selectable: fn(W, c_int);
    gtk_combo_box_text_new: fn() -> W;
    gtk_combo_box_text_append_text: fn(W, *const c_char);
    gtk_combo_box_text_remove_all: fn(W);
    gtk_combo_box_get_active: fn(W) -> c_int;
    gtk_combo_box_set_active: fn(W, c_int);
    gtk_button_new_with_label: fn(*const c_char) -> W;
    gtk_progress_bar_new: fn() -> W;
    gtk_progress_bar_set_fraction: fn(W, f64);
    gtk_dialog_add_button: fn(W, *const c_char, c_int) -> W;
    gtk_dialog_run: fn(W) -> c_int;
    gtk_widget_set_sensitive: fn(W, c_int);
    gtk_widget_set_visible: fn(W, c_int);
    gtk_widget_set_margin_start: fn(W, c_int);
    gtk_widget_set_margin_end: fn(W, c_int);
    gtk_widget_set_margin_top: fn(W, c_int);
    gtk_widget_set_margin_bottom: fn(W, c_int);
    gtk_widget_show_all: fn(W);
    gtk_widget_destroy: fn(W);
}

static GTK: OnceLock<Gtk> = OnceLock::new();

fn gtk() -> &'static Gtk {
    GTK.get().expect("GTK is loaded")
}

fn text(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_default()
}

const VERTICAL: c_int = 1;
const HORIZONTAL: c_int = 0;
const SHADOW_IN: c_int = 1;
const MODAL: c_int = 1;
const QUESTION: c_int = 2;
const BUTTONS_NONE: c_int = 0;
const RESPONSE_ACCEPT: c_int = -3;
const RESPONSE_CANCEL: c_int = -6;

struct Gui {
    window: W,
    list: W,
    channels: W,
    buttons: Vec<(Button, W)>,
    status: W,
    progress: W,
}

impl View for Gui {
    fn set_versions(&self, rows: &[String], selected: Option<usize>) {
        let g = gtk();
        unsafe {
            loop {
                let row = (g.gtk_list_box_get_row_at_index)(self.list, 0);
                if row.is_null() {
                    break;
                }
                (g.gtk_widget_destroy)(row);
            }
            for row in rows {
                let label = (g.gtk_label_new)(text(row).as_ptr());
                (g.gtk_label_set_xalign)(label, 0.0);
                (g.gtk_widget_set_margin_start)(label, 6);
                (g.gtk_widget_set_margin_end)(label, 6);
                (g.gtk_widget_set_margin_top)(label, 4);
                (g.gtk_widget_set_margin_bottom)(label, 4);
                (g.gtk_list_box_insert)(self.list, label, -1);
            }
            (g.gtk_widget_show_all)(self.list);
            if let Some(i) = selected {
                let row = (g.gtk_list_box_get_row_at_index)(self.list, i as c_int);
                (g.gtk_list_box_select_row)(self.list, row);
            }
        }
    }

    fn set_channels(&self, rows: &[String], selected: Option<usize>) {
        let g = gtk();
        unsafe {
            (g.gtk_combo_box_text_remove_all)(self.channels);
            for row in rows {
                (g.gtk_combo_box_text_append_text)(self.channels, text(row).as_ptr());
            }
            (g.gtk_combo_box_set_active)(self.channels, selected.map_or(-1, |i| i as c_int));
        }
    }

    fn selected_version(&self) -> Option<usize> {
        let g = gtk();
        let row = unsafe { (g.gtk_list_box_get_selected_row)(self.list) };
        if row.is_null() {
            return None;
        }
        usize::try_from(unsafe { (g.gtk_list_box_row_get_index)(row) }).ok()
    }

    fn selected_channel(&self) -> Option<usize> {
        usize::try_from(unsafe { (gtk().gtk_combo_box_get_active)(self.channels) }).ok()
    }

    fn enable(&self, button: Button, on: bool) {
        if let Some((_, w)) = self.buttons.iter().find(|(b, _)| *b == button) {
            unsafe { (gtk().gtk_widget_set_sensitive)(*w, on.into()) };
        }
    }

    fn set_status(&self, status: &str) {
        unsafe { (gtk().gtk_label_set_text)(self.status, text(status).as_ptr()) };
    }

    fn set_progress(&self, fraction: Option<f64>) {
        let g = gtk();
        unsafe {
            (g.gtk_widget_set_visible)(self.progress, fraction.is_some().into());
            (g.gtk_progress_bar_set_fraction)(self.progress, fraction.unwrap_or(0.0));
        }
    }
}

fn confirm(question: &str, action: &str) -> bool {
    let g = gtk();
    unsafe {
        let format = text("%s");
        let dialog = (g.gtk_message_dialog_new)(
            WINDOW.get(),
            MODAL,
            QUESTION,
            BUTTONS_NONE,
            format.as_ptr(),
            text(question).as_ptr(),
        );
        (g.gtk_dialog_add_button)(dialog, text("_Cancel").as_ptr(), RESPONSE_CANCEL);
        (g.gtk_dialog_add_button)(dialog, text(action).as_ptr(), RESPONSE_ACCEPT);
        let response = (g.gtk_dialog_run)(dialog);
        (g.gtk_widget_destroy)(dialog);
        response == RESPONSE_ACCEPT
    }
}

thread_local! {
    static WINDOW: std::cell::Cell<W> = const { std::cell::Cell::new(std::ptr::null_mut()) };
}

unsafe extern "C" fn quit() {
    unsafe { (gtk().gtk_main_quit)() };
}

unsafe extern "C" fn changed() {
    with_app(App::selection_changed);
}

unsafe extern "C" fn clicked(_widget: W, data: *mut c_void) {
    let button = BUTTONS[data as usize].0;
    if button == Button::Remove {
        let Some(name) = with_app(|app| app.selected()).flatten() else {
            return;
        };
        if !confirm(&format!("Remove {name}?"), "_Remove") {
            return;
        }
    }
    with_app(|app| app.clicked(button));
}

unsafe extern "C" fn idle(_: *mut c_void) -> c_int {
    with_app(App::wake_up).is_none().into()
}

fn wake() {
    unsafe { (gtk().g_idle_add)(idle, std::ptr::null_mut()) };
}

fn connect(widget: W, signal: &str, callback: Callback, data: usize) {
    let signal = text(signal);
    unsafe {
        (gtk().g_signal_connect_data)(
            widget,
            signal.as_ptr(),
            callback,
            data as *mut c_void,
            std::ptr::null_mut(),
            0,
        )
    };
}

pub fn run(root: PathBuf, index: String) -> Result<()> {
    let lib = unsafe { libloading::Library::new("libgtk-3.so.0") }.context("gui needs GTK 3")?;
    let g = Gtk::load(&lib)?;
    std::mem::forget(lib);
    let g = GTK.get_or_init(|| g);
    unsafe {
        (g.g_set_prgname)(text("openmodelicaup").as_ptr());
        // Without WAYLAND_DISPLAY, GDK still connects to wayland-0 in
        // XDG_RUNTIME_DIR, such as the compositor of WSLg, while DISPLAY names
        // the X server to use. Qt uses X11 then, and so does this.
        let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        if !set("WAYLAND_DISPLAY") && !set("GDK_BACKEND") && set("DISPLAY") {
            (g.gdk_set_allowed_backends)(text("x11").as_ptr());
        }
        if (g.gtk_init_check)(std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
            bail!("gui cannot open a display");
        }
    }
    let gui = unsafe { build(g) };
    WINDOW.set(gui.window);
    unsafe {
        (g.gtk_widget_show_all)(gui.window);
        (g.gtk_widget_set_visible)(gui.progress, 0);
    }
    App::install(Box::new(gui), root, index, wake);
    unsafe { (g.gtk_main)() };
    Ok(())
}

unsafe fn build(g: &Gtk) -> Gui {
    unsafe {
        let window = (g.gtk_window_new)(0);
        (g.gtk_window_set_title)(window, text(TITLE).as_ptr());
        (g.gtk_window_set_icon_name)(window, text("system-software-install").as_ptr());
        (g.gtk_window_set_default_size)(window, 560, 460);
        (g.gtk_container_set_border_width)(window, 12);
        connect(window, "destroy", quit, 0);

        let column = (g.gtk_box_new)(VERTICAL, 8);
        (g.gtk_container_add)(window, column);
        let label = |s: &str| {
            let label = (g.gtk_label_new)(text(s).as_ptr());
            (g.gtk_label_set_xalign)(label, 0.0);
            label
        };
        (g.gtk_box_pack_start)(column, label("Installed versions"), 0, 0, 0);
        let scrolled = (g.gtk_scrolled_window_new)(std::ptr::null_mut(), std::ptr::null_mut());
        (g.gtk_scrolled_window_set_shadow_type)(scrolled, SHADOW_IN);
        let list = (g.gtk_list_box_new)();
        (g.gtk_container_add)(scrolled, list);
        (g.gtk_box_pack_start)(column, scrolled, 1, 1, 0);
        connect(list, "row-selected", changed, 0);

        let mut buttons = Vec::new();
        let mut button = |i: usize| {
            let (b, name) = BUTTONS[i];
            let w = (g.gtk_button_new_with_label)(text(name).as_ptr());
            connect(
                w,
                "clicked",
                std::mem::transmute::<unsafe extern "C" fn(W, *mut c_void), Callback>(clicked),
                i,
            );
            buttons.push((b, w));
            w
        };
        let row = (g.gtk_box_new)(HORIZONTAL, 6);
        for i in 1..BUTTONS.len() {
            (g.gtk_box_pack_start)(row, button(i), 0, 0, 0);
        }
        (g.gtk_box_pack_start)(column, row, 0, 0, 0);

        (g.gtk_box_pack_start)(column, label("Channel"), 0, 0, 6);
        let row = (g.gtk_box_new)(HORIZONTAL, 6);
        let channels = (g.gtk_combo_box_text_new)();
        connect(channels, "changed", changed, 0);
        (g.gtk_box_pack_start)(row, channels, 1, 1, 0);
        (g.gtk_box_pack_start)(row, button(0), 0, 0, 0);
        (g.gtk_box_pack_start)(column, row, 0, 0, 0);

        let progress = (g.gtk_progress_bar_new)();
        (g.gtk_box_pack_start)(column, progress, 0, 0, 0);
        let status = label("");
        (g.gtk_label_set_line_wrap)(status, 1);
        (g.gtk_label_set_selectable)(status, 1);
        (g.gtk_box_pack_start)(column, status, 0, 0, 0);
        Gui {
            window,
            list,
            channels,
            buttons,
            status,
            progress,
        }
    }
}
