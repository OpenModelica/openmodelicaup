//! The window with GTK 3, which is loaded when gui starts: the program must
//! also run where GTK is not installed.

use std::ffi::{CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};

use super::{App, BUTTONS, Button, Config, Field, Mark, TITLE, View, with_app};

type W = *mut c_void;

#[repr(C)]
struct GList {
    data: *mut c_void,
    next: *mut GList,
    prev: *mut GList,
}
type Callback = unsafe extern "C" fn();

macro_rules! functions {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Gtk {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            gtk_message_dialog_new: unsafe extern "C" fn(W, c_int, c_int, c_int, *const c_char, ...) -> W,
            gtk_file_chooser_dialog_new: unsafe extern "C" fn(*const c_char, W, c_int, *const c_char, ...) -> W,
        }

        impl Gtk {
            fn load(lib: &libloading::Library) -> Result<Gtk, libloading::Error> {
                unsafe {
                    Ok(Gtk {
                        $($name: *lib.get(concat!(stringify!($name), "\0").as_bytes())?,)*
                        gtk_message_dialog_new: *lib.get(b"gtk_message_dialog_new\0")?,
                        gtk_file_chooser_dialog_new: *lib.get(b"gtk_file_chooser_dialog_new\0")?,
                    })
                }
            }
        }
    };
}

functions! {
    g_set_prgname: fn(*const c_char);
    g_markup_escape_text: fn(*const c_char, isize) -> *mut c_char;
    g_free: fn(*mut c_void);
    g_error_free: fn(*mut c_void);
    g_object_unref: fn(W);
    g_list_free: fn(*mut GList);
    gtk_cell_layout_get_cells: fn(W) -> *mut GList;
    gtk_cell_layout_clear_attributes: fn(W, W);
    gtk_cell_layout_add_attribute: fn(W, W, *const c_char, c_int);
    gdk_pixbuf_new_from_file_at_scale: fn(*const c_char, c_int, c_int, c_int, *mut *mut c_void) -> W;
    gtk_image_new_from_pixbuf: fn(W) -> W;
    gtk_image_new_from_icon_name: fn(*const c_char, c_int) -> W;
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
    gtk_list_box_set_activate_on_single_click: fn(W, c_int);
    gtk_label_new: fn(*const c_char) -> W;
    gtk_label_set_text: fn(W, *const c_char);
    gtk_label_set_markup: fn(W, *const c_char);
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
    gtk_dialog_new: fn() -> W;
    gtk_dialog_get_content_area: fn(W) -> W;
    gtk_dialog_set_default_response: fn(W, c_int);
    gtk_window_set_transient_for: fn(W, W);
    gtk_window_set_modal: fn(W, c_int);
    gtk_grid_new: fn() -> W;
    gtk_grid_attach: fn(W, W, c_int, c_int, c_int, c_int);
    gtk_grid_set_row_spacing: fn(W, c_uint);
    gtk_grid_set_column_spacing: fn(W, c_uint);
    gtk_entry_new: fn() -> W;
    gtk_entry_set_text: fn(W, *const c_char);
    gtk_entry_get_text: fn(W) -> *const c_char;
    gtk_entry_set_placeholder_text: fn(W, *const c_char);
    gtk_entry_set_width_chars: fn(W, c_int);
    gtk_entry_set_activates_default: fn(W, c_int);
    gtk_file_chooser_get_filename: fn(W) -> *mut c_char;
    gtk_file_chooser_set_current_folder: fn(W, *const c_char) -> c_int;
    gtk_widget_get_toplevel: fn(W) -> W;
    gtk_widget_set_hexpand: fn(W, c_int);
    gtk_check_button_new_with_label: fn(*const c_char) -> W;
    gtk_toggle_button_get_active: fn(W) -> c_int;
    gtk_toggle_button_set_active: fn(W, c_int);
    gtk_widget_set_sensitive: fn(W, c_int);
    gtk_widget_set_visible: fn(W, c_int);
    gtk_widget_set_size_request: fn(W, c_int, c_int);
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
const LARGE_TOOLBAR: c_int = 3;
const MODAL: c_int = 1;
const QUESTION: c_int = 2;
const BUTTONS_NONE: c_int = 0;
const RESPONSE_ACCEPT: c_int = -3;
const RESPONSE_CANCEL: c_int = -6;
const SELECT_FOLDER: c_int = 2;

struct Gui {
    window: W,
    current: W,
    list: W,
    programs: W,
    channels: W,
    builds: W,
    cli: W,
    buttons: Vec<(Button, W)>,
    status: W,
    progress: W,
}

fn escape(s: &str) -> String {
    let g = gtk();
    unsafe {
        let escaped = (g.g_markup_escape_text)(text(s).as_ptr(), -1);
        let out = std::ffi::CStr::from_ptr(escaped).to_string_lossy().into_owned();
        (g.g_free)(escaped.cast());
        out
    }
}

fn markup_label(markup: &str) -> W {
    let g = gtk();
    unsafe {
        let label = (g.gtk_label_new)(std::ptr::null());
        (g.gtk_label_set_markup)(label, text(markup).as_ptr());
        (g.gtk_label_set_xalign)(label, 0.0);
        label
    }
}

/// The icon of a program at 24 pixels, or a generic one.
fn icon(path: Option<&std::path::Path>) -> W {
    let g = gtk();
    unsafe {
        if let Some(path) = path.and_then(|p| p.to_str()) {
            let mut error = std::ptr::null_mut();
            let pixbuf = (g.gdk_pixbuf_new_from_file_at_scale)(text(path).as_ptr(), 24, 24, 1, &mut error);
            if !pixbuf.is_null() {
                let image = (g.gtk_image_new_from_pixbuf)(pixbuf);
                (g.g_object_unref)(pixbuf);
                return image;
            }
            (g.g_error_free)(error);
        }
        (g.gtk_image_new_from_icon_name)(text("application-x-executable").as_ptr(), LARGE_TOOLBAR)
    }
}

/// Puts the widgets `rows` into the list box `list`.
fn fill(list: W, rows: Vec<W>, selected: Option<usize>) {
    let g = gtk();
    unsafe {
        loop {
            let row = (g.gtk_list_box_get_row_at_index)(list, 0);
            if row.is_null() {
                break;
            }
            (g.gtk_widget_destroy)(row);
        }
        for row in rows {
            (g.gtk_widget_set_margin_start)(row, 6);
            (g.gtk_widget_set_margin_end)(row, 6);
            (g.gtk_widget_set_margin_top)(row, 4);
            (g.gtk_widget_set_margin_bottom)(row, 4);
            (g.gtk_list_box_insert)(list, row, -1);
        }
        (g.gtk_widget_show_all)(list);
        if let Some(i) = selected {
            let row = (g.gtk_list_box_get_row_at_index)(list, i as c_int);
            (g.gtk_list_box_select_row)(list, row);
        }
    }
}

/// Makes the combo box show its rows as markup.
fn markup_combo(combo: W) {
    let g = gtk();
    unsafe {
        let cells = (g.gtk_cell_layout_get_cells)(combo);
        if !cells.is_null() {
            let cell = (*cells).data;
            (g.gtk_cell_layout_clear_attributes)(combo, cell);
            (g.gtk_cell_layout_add_attribute)(combo, cell, text("markup").as_ptr(), 0);
            (g.g_list_free)(cells);
        }
    }
}

fn mark(mark: Mark) -> &'static str {
    match mark {
        Mark::Check => "<span foreground=\"#26a269\" weight=\"bold\">✔</span>",
        Mark::Warning => "<span foreground=\"#e5a50a\" weight=\"bold\">⚠</span>",
        Mark::None => "<span fgalpha=\"1\">✔</span>",
    }
}

fn fill_combo(combo: W, rows: &[(String, Mark)], selected: Option<usize>) {
    let g = gtk();
    unsafe {
        (g.gtk_combo_box_text_remove_all)(combo);
        for (row, m) in rows {
            let markup = format!("{} {}", mark(*m), escape(row));
            (g.gtk_combo_box_text_append_text)(combo, text(&markup).as_ptr());
        }
        (g.gtk_combo_box_set_active)(combo, selected.map_or(-1, |i| i as c_int));
    }
}

fn selected(list: W) -> Option<usize> {
    let g = gtk();
    let row = unsafe { (g.gtk_list_box_get_selected_row)(list) };
    if row.is_null() {
        return None;
    }
    usize::try_from(unsafe { (g.gtk_list_box_row_get_index)(row) }).ok()
}

impl View for Gui {
    fn set_current(&self, current: &str) {
        let markup = format!("<big><b>{}</b></big>", escape(current));
        unsafe { (gtk().gtk_label_set_markup)(self.current, text(&markup).as_ptr()) };
    }

    fn set_versions(&self, rows: &[String], current: Option<usize>, selected: Option<usize>) {
        let rows = (rows.iter().enumerate())
            .map(|(i, name)| {
                let name = escape(name);
                markup_label(&match Some(i) == current {
                    true => format!("<span foreground=\"#e5a50a\">★</span> <b>{name}</b>"),
                    false => format!("<span fgalpha=\"1\">★</span> {name}"),
                })
            })
            .collect();
        fill(self.list, rows, selected);
    }

    fn set_programs(&self, programs: &[crate::menu::Entry]) {
        let g = gtk();
        let rows = (programs.iter())
            .map(|p| unsafe {
                let row = (g.gtk_box_new)(HORIZONTAL, 8);
                (g.gtk_box_pack_start)(row, icon(p.icon.as_deref()), 0, 0, 0);
                (g.gtk_box_pack_start)(row, markup_label(&escape(&p.name)), 1, 1, 0);
                row
            })
            .collect();
        fill(self.programs, rows, None);
    }

    fn selected_program(&self) -> Option<usize> {
        selected(self.programs)
    }

    fn set_channels(&self, rows: &[(String, Mark)], selected: Option<usize>) {
        fill_combo(self.channels, rows, selected);
    }

    fn set_builds(&self, rows: &[(String, Mark)], selected: Option<usize>) {
        fill_combo(self.builds, rows, selected);
        unsafe { (gtk().gtk_widget_set_sensitive)(self.builds, (rows.len() > 1).into()) };
    }

    fn set_cli(&self, checked: bool, enabled: bool) {
        let g = gtk();
        unsafe {
            (g.gtk_toggle_button_set_active)(self.cli, checked.into());
            (g.gtk_widget_set_sensitive)(self.cli, enabled.into());
        }
    }

    fn cli(&self) -> bool {
        unsafe { (gtk().gtk_toggle_button_get_active)(self.cli) != 0 }
    }

    fn selected_build(&self) -> Option<usize> {
        usize::try_from(unsafe { (gtk().gtk_combo_box_get_active)(self.builds) }).ok()
    }

    fn selected_version(&self) -> Option<usize> {
        selected(self.list)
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

unsafe extern "C" fn activated() {
    with_app(|app| app.clicked(Button::Start));
}

fn entry_text(entry: W) -> String {
    unsafe { std::ffi::CStr::from_ptr((gtk().gtk_entry_get_text)(entry)) }
        .to_string_lossy()
        .into_owned()
}

unsafe extern "C" fn choose_root(_button: W, entry: *mut c_void) {
    let g = gtk();
    unsafe {
        let chooser = (g.gtk_file_chooser_dialog_new)(
            text("Root directory").as_ptr(),
            (g.gtk_widget_get_toplevel)(entry),
            SELECT_FOLDER,
            text("_Cancel").as_ptr(),
            RESPONSE_CANCEL,
            text("_Select").as_ptr(),
            RESPONSE_ACCEPT,
            std::ptr::null::<c_char>(),
        );
        let current = entry_text(entry);
        if !current.is_empty() {
            (g.gtk_file_chooser_set_current_folder)(chooser, text(&current).as_ptr());
        }
        if (g.gtk_dialog_run)(chooser) == RESPONSE_ACCEPT {
            let name = (g.gtk_file_chooser_get_filename)(chooser);
            if !name.is_null() {
                (g.gtk_entry_set_text)(entry, name);
                (g.g_free)(name.cast());
            }
        }
        (g.gtk_widget_destroy)(chooser);
    }
}

/// The values that the user saves in the settings dialog; the first field
/// is a directory.
fn settings_dialog(fields: &[Field; 3]) -> Option<[String; 3]> {
    let g = gtk();
    unsafe {
        let dialog = (g.gtk_dialog_new)();
        (g.gtk_window_set_title)(dialog, text("Settings").as_ptr());
        (g.gtk_window_set_transient_for)(dialog, WINDOW.get());
        (g.gtk_window_set_modal)(dialog, 1);
        (g.gtk_dialog_add_button)(dialog, text("_Cancel").as_ptr(), RESPONSE_CANCEL);
        (g.gtk_dialog_add_button)(dialog, text("_Save").as_ptr(), RESPONSE_ACCEPT);
        (g.gtk_dialog_set_default_response)(dialog, RESPONSE_ACCEPT);
        let grid = (g.gtk_grid_new)();
        (g.gtk_grid_set_row_spacing)(grid, 6);
        (g.gtk_grid_set_column_spacing)(grid, 8);
        (g.gtk_container_set_border_width)(grid, 12);
        (g.gtk_container_add)((g.gtk_dialog_get_content_area)(dialog), grid);
        let row = |top: c_int, field: &Field, choose: bool| {
            (g.gtk_grid_attach)(grid, markup_label(&escape(field.name)), 0, top, 1, 1);
            let entry = (g.gtk_entry_new)();
            (g.gtk_entry_set_placeholder_text)(entry, text(&field.default).as_ptr());
            (g.gtk_entry_set_width_chars)(entry, 48);
            (g.gtk_entry_set_activates_default)(entry, 1);
            (g.gtk_widget_set_hexpand)(entry, 1);
            (g.gtk_grid_attach)(grid, entry, 1, top, if choose { 1 } else { 2 }, 1);
            let value = if field.fixed.is_some() {
                &field.default
            } else {
                &field.value
            };
            (g.gtk_entry_set_text)(entry, text(value).as_ptr());
            if choose {
                let button = (g.gtk_button_new_with_label)(text("Choose…").as_ptr());
                let callback = std::mem::transmute::<unsafe extern "C" fn(W, *mut c_void), Callback>(choose_root);
                connect(button, "clicked", callback, entry as usize);
                (g.gtk_widget_set_sensitive)(button, field.fixed.is_none().into());
                (g.gtk_grid_attach)(grid, button, 2, top, 1, 1);
            }
            if let Some(from) = field.fixed {
                (g.gtk_widget_set_sensitive)(entry, 0);
                let note = format!(
                    "<small>Set by {}, which decides before the settings file</small>",
                    escape(from)
                );
                (g.gtk_grid_attach)(grid, markup_label(&note), 1, top + 1, 2, 1);
            }
            entry
        };
        let entries: Vec<W> = (fields.iter().enumerate())
            .map(|(i, f)| row(2 * i as c_int, f, i == 0))
            .collect();
        let note = "<small>An empty field uses the default, which it shows in grey.</small>";
        (g.gtk_grid_attach)(grid, markup_label(note), 0, 2 * fields.len() as c_int, 3, 1);
        (g.gtk_widget_show_all)(dialog);
        let saved = (g.gtk_dialog_run)(dialog) == RESPONSE_ACCEPT;
        let out = saved.then(|| std::array::from_fn(|i| entry_text(entries[i])));
        (g.gtk_widget_destroy)(dialog);
        out
    }
}

unsafe extern "C" fn clicked(_widget: W, data: *mut c_void) {
    let button = BUTTONS[data as usize].0;
    if button == Button::Settings {
        let Some(fields) = with_app(|app| app.settings()).flatten() else {
            return;
        };
        if let Some(values) = settings_dialog(&fields) {
            with_app(|app| app.save_settings(&values));
        }
        return;
    }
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

pub fn run(config: Config) -> Result<()> {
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
    App::install(Box::new(gui), config, wake);
    unsafe { (g.gtk_main)() };
    Ok(())
}

unsafe fn build(g: &Gtk) -> Gui {
    unsafe {
        let window = (g.gtk_window_new)(0);
        (g.gtk_window_set_title)(window, text(TITLE).as_ptr());
        (g.gtk_window_set_icon_name)(window, text("system-software-install").as_ptr());
        (g.gtk_window_set_default_size)(window, 640, 480);
        (g.gtk_container_set_border_width)(window, 12);
        connect(window, "destroy", quit, 0);

        let column = (g.gtk_box_new)(VERTICAL, 8);
        (g.gtk_container_add)(window, column);
        let label = |s: &str| {
            let label = (g.gtk_label_new)(text(s).as_ptr());
            (g.gtk_label_set_xalign)(label, 0.0);
            label
        };
        let header = (g.gtk_box_new)(HORIZONTAL, 6);
        let current = label("");
        (g.gtk_box_pack_start)(header, current, 1, 1, 0);
        (g.gtk_box_pack_start)(column, header, 0, 0, 0);
        let lists = (g.gtk_box_new)(HORIZONTAL, 12);
        (g.gtk_box_pack_start)(column, lists, 1, 1, 0);
        let scrolled_list = |title: &str| {
            let side = (g.gtk_box_new)(VERTICAL, 8);
            (g.gtk_box_pack_start)(side, label(title), 0, 0, 0);
            let scrolled = (g.gtk_scrolled_window_new)(std::ptr::null_mut(), std::ptr::null_mut());
            (g.gtk_scrolled_window_set_shadow_type)(scrolled, SHADOW_IN);
            let list = (g.gtk_list_box_new)();
            (g.gtk_container_add)(scrolled, list);
            (g.gtk_box_pack_start)(side, scrolled, 1, 1, 0);
            connect(list, "row-selected", changed, 0);
            (side, list)
        };
        let (versions, list) = scrolled_list("Installed versions");
        (g.gtk_box_pack_start)(lists, versions, 1, 1, 0);
        let (programs_side, programs) = scrolled_list("Programs");
        (g.gtk_widget_set_size_request)(programs_side, 180, -1);
        (g.gtk_box_pack_start)(lists, programs_side, 0, 1, 0);
        (g.gtk_list_box_set_activate_on_single_click)(programs, 0);
        connect(programs, "row-activated", activated, 0);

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
        for i in [1, 2] {
            (g.gtk_box_pack_start)(row, button(i), 0, 0, 0);
        }
        (g.gtk_box_pack_start)(versions, row, 0, 0, 0);
        (g.gtk_box_pack_start)(programs_side, button(3), 0, 0, 0);
        (g.gtk_box_pack_start)(header, button(4), 0, 0, 0);

        let row = (g.gtk_box_new)(HORIZONTAL, 6);
        (g.gtk_box_pack_start)(row, label("Channel and build"), 1, 1, 0);
        let cli = (g.gtk_check_button_new_with_label)(text("Command-line tools only").as_ptr());
        (g.gtk_box_pack_start)(row, cli, 0, 0, 0);
        (g.gtk_box_pack_start)(column, row, 0, 0, 6);
        let row = (g.gtk_box_new)(HORIZONTAL, 6);
        let channels = (g.gtk_combo_box_text_new)();
        markup_combo(channels);
        connect(channels, "changed", changed, 0);
        (g.gtk_widget_set_size_request)(channels, 140, -1);
        (g.gtk_box_pack_start)(row, channels, 0, 0, 0);
        let builds = (g.gtk_combo_box_text_new)();
        markup_combo(builds);
        connect(builds, "changed", changed, 0);
        (g.gtk_box_pack_start)(row, builds, 1, 1, 0);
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
            current,
            list,
            programs,
            channels,
            builds,
            cli,
            buttons,
            status,
            progress,
        }
    }
}
