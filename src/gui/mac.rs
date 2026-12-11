//! The window with AppKit.

use std::cell::RefCell;
use std::ffi::c_void;

use anyhow::{Context, Result};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBorderType, NSButton, NSColor, NSControl, NSControlStateValueOff,
    NSControlStateValueOn, NSControlTextEditingDelegate, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSImage, NSImageCell, NSImageScaling, NSMenu, NSMenuItem, NSModalResponseOK, NSOpenPanel, NSPopUpButton,
    NSProgressIndicator, NSScrollView, NSTableColumn, NSTableView, NSTableViewDataSource, NSTableViewDelegate,
    NSTextField, NSView, NSWindow, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSIndexSet, NSInteger, NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange,
    NSRect, NSSize, NSString,
};

use super::{App, BUTTONS, Button, Config, Field, Mark, TITLE, View, with_app};

/// The rows of the table of the versions (tag 0) and of the programs (tag 1),
/// and the icons of the programs.
#[derive(Default)]
struct Rows {
    text: [RefCell<Vec<Retained<AnyObject>>>; 2],
    icons: RefCell<Vec<Retained<NSImage>>>,
}

impl Rows {
    fn of(&self, table: &NSTableView) -> &RefCell<Vec<Retained<AnyObject>>> {
        &self.text[usize::from(table.tag() == 1)]
    }
}

/// `sign` in `color`, a space and `text`, in bold with `bold`.
fn signed(sign: char, color: &NSColor, text: &str, bold: bool) -> Retained<NSMutableAttributedString> {
    let out = NSMutableAttributedString::initWithString(
        NSMutableAttributedString::alloc(),
        &NSString::from_str(&format!("{sign} {text}")),
    );
    let n = sign.len_utf16();
    unsafe {
        out.addAttribute_value_range(NSForegroundColorAttributeName, color, NSRange::new(0, n));
        if bold {
            let font = NSFont::boldSystemFontOfSize(13.0);
            out.addAttribute_value_range(
                NSFontAttributeName,
                &font,
                NSRange::new(n + 1, text.encode_utf16().count()),
            );
        }
    }
    out
}

/// `name` after a star, which is yellow and the name bold for the current
/// version, and clear for the others.
fn version_row(name: &str, current: bool) -> Retained<AnyObject> {
    let color = if current {
        NSColor::systemYellowColor()
    } else {
        NSColor::clearColor()
    };
    Retained::into_super(Retained::into_super(Retained::into_super(signed(
        '★', &color, name, current,
    ))))
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and Delegate has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenModelicaUpDelegate"]
    #[ivars = Rows]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn last_window_closed(&self, _sender: &NSApplication) -> bool {
            true
        }
    }

    unsafe impl NSTableViewDataSource for Delegate {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn rows(&self, table: &NSTableView) -> NSInteger {
            self.ivars().of(table).borrow().len() as NSInteger
        }

        #[unsafe(method_id(tableView:objectValueForTableColumn:row:))]
        fn value(&self, table: &NSTableView, column: Option<&NSTableColumn>, row: NSInteger) -> Option<Retained<AnyObject>> {
            let row = usize::try_from(row).unwrap_or(usize::MAX);
            if column.is_some_and(|c| c.identifier().to_string() == "icon") {
                let icons = self.ivars().icons.borrow();
                icons.get(row).map(|i| Retained::into_super(Retained::into_super(i.clone())))
            } else {
                self.ivars().of(table).borrow().get(row).cloned()
            }
        }
    }

    unsafe impl NSControlTextEditingDelegate for Delegate {}

    unsafe impl NSTableViewDelegate for Delegate {
        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_did_change(&self, _notification: &NSNotification) {
            with_app(App::selection_changed);
        }
    }

    impl Delegate {
        #[unsafe(method(clicked:))]
        fn clicked(&self, sender: &NSControl) {
            if let Some((button, _)) = usize::try_from(sender.tag()).ok().and_then(|i| BUTTONS.get(i)) {
                clicked(self, *button);
            }
        }

        #[unsafe(method(chooseRoot:))]
        fn choose_root(&self, _sender: &AnyObject) {
            choose_root();
        }

        #[unsafe(method(changed:))]
        fn changed(&self, _sender: &AnyObject) {
            with_app(App::selection_changed);
        }

        #[unsafe(method(start:))]
        fn start(&self, _sender: &AnyObject) {
            with_app(|app| app.clicked(Button::Start));
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Delegate> {
        let this = Delegate::alloc(mtm).set_ivars(Rows::default());
        unsafe { msg_send![super(this), init] }
    }
}

struct Mac {
    delegate: Retained<Delegate>,
    current: Retained<NSTextField>,
    table: Retained<NSTableView>,
    programs: Retained<NSTableView>,
    channels: Retained<NSPopUpButton>,
    builds: Retained<NSPopUpButton>,
    cli: Retained<NSButton>,
    buttons: Vec<Retained<NSButton>>,
    progress: Retained<NSProgressIndicator>,
    status: Retained<NSTextField>,
}

fn fill_popup(popup: &NSPopUpButton, rows: &[(String, Mark)], selected: Option<usize>) {
    popup.removeAllItems();
    for (row, mark) in rows {
        popup.addItemWithTitle(&NSString::from_str(row));
        let (sign, color) = match mark {
            Mark::Check => ('✔', NSColor::systemGreenColor()),
            Mark::Warning => ('⚠', NSColor::systemYellowColor()),
            Mark::None => ('✔', NSColor::clearColor()),
        };
        if let Some(item) = popup.lastItem() {
            item.setAttributedTitle(Some(&signed(sign, &color, row, false)));
        }
    }
    popup.selectItemAtIndex(selected.map_or(-1, |i| i as NSInteger));
}

impl Mac {
    fn fill(&self, table: &NSTableView, rows: Vec<Retained<AnyObject>>, selected: Option<usize>) {
        *self.delegate.ivars().of(table).borrow_mut() = rows;
        table.reloadData();
        match selected {
            Some(i) => table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(i), false),
            None => unsafe { table.deselectAll(None) },
        }
    }
}

impl View for Mac {
    fn set_current(&self, text: &str) {
        self.current.setStringValue(&NSString::from_str(text));
    }

    fn set_versions(&self, rows: &[String], current: Option<usize>, selected: Option<usize>) {
        let rows = rows
            .iter()
            .enumerate()
            .map(|(i, r)| version_row(r, current == Some(i)))
            .collect();
        self.fill(&self.table, rows, selected);
    }

    fn set_programs(&self, programs: &[crate::menu::Entry]) {
        let workspace = NSWorkspace::sharedWorkspace();
        *self.delegate.ivars().icons.borrow_mut() = (programs.iter())
            .map(|p| workspace.iconForFile(&NSString::from_str(&p.program.to_string_lossy())))
            .collect();
        let rows = (programs.iter())
            .map(|p| Retained::into_super(Retained::into_super(NSString::from_str(&p.name))))
            .collect();
        self.fill(&self.programs, rows, None);
    }

    fn selected_program(&self) -> Option<usize> {
        usize::try_from(self.programs.selectedRow()).ok()
    }

    fn set_channels(&self, rows: &[(String, Mark)], selected: Option<usize>) {
        fill_popup(&self.channels, rows, selected);
    }

    fn set_builds(&self, rows: &[(String, Mark)], selected: Option<usize>) {
        fill_popup(&self.builds, rows, selected);
        self.builds.setEnabled(rows.len() > 1);
    }

    fn set_cli(&self, checked: bool, enabled: bool) {
        self.cli.setState(if checked {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.cli.setEnabled(enabled);
    }

    fn cli(&self) -> bool {
        self.cli.state() == NSControlStateValueOn
    }

    fn selected_build(&self) -> Option<usize> {
        usize::try_from(self.builds.indexOfSelectedItem()).ok()
    }

    fn selected_version(&self) -> Option<usize> {
        usize::try_from(self.table.selectedRow()).ok()
    }

    fn selected_channel(&self) -> Option<usize> {
        usize::try_from(self.channels.indexOfSelectedItem()).ok()
    }

    fn enable(&self, button: Button, on: bool) {
        if let Some(i) = BUTTONS.iter().position(|(b, _)| *b == button) {
            self.buttons[i].setEnabled(on);
        }
    }

    fn set_status(&self, text: &str) {
        self.status.setStringValue(&NSString::from_str(text));
    }

    fn set_progress(&self, fraction: Option<f64>) {
        self.progress.setHidden(fraction.is_none());
        self.progress.setDoubleValue(fraction.unwrap_or(0.0));
    }
}

thread_local! {
    /// The root field of the open settings dialog.
    static ROOT_FIELD: RefCell<Option<Retained<NSTextField>>> = const { RefCell::new(None) };
}

fn choose_root() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(field) = ROOT_FIELD.with_borrow(Clone::clone) else {
        return;
    };
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseDirectories(true);
    panel.setCanChooseFiles(false);
    panel.setCanCreateDirectories(true);
    if panel.runModal() == NSModalResponseOK
        && let Some(path) = panel.URL().and_then(|url| url.path())
    {
        field.setStringValue(&path);
    }
}

/// The values that the user saves in the settings dialog; the first field
/// is a directory.
fn settings_dialog(target: &AnyObject, fields: &[Field; 3]) -> Option<[String; 3]> {
    let mtm = MainThreadMarker::new()?;
    let ns = NSString::from_str;
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns("Settings"));
    alert.setInformativeText(&ns("An empty field uses the default, which it shows in grey."));
    alert.addButtonWithTitle(&ns("Save"));
    alert.addButtonWithTitle(&ns("Cancel"));
    let view = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, 480.0, 170.0));
    let row = |y: f64, f: &Field, width: f64| {
        let label = NSTextField::labelWithString(&ns(f.name), mtm);
        label.setFrame(rect(0.0, y + 3.0, 110.0, 18.0));
        view.addSubview(&label);
        let value = if f.fixed.is_some() { &f.default } else { &f.value };
        let field = NSTextField::textFieldWithString(&ns(value), mtm);
        field.setFrame(rect(115.0, y, width, 24.0));
        field.setPlaceholderString(Some(&ns(&f.default)));
        view.addSubview(&field);
        if let Some(from) = f.fixed {
            field.setEnabled(false);
            let note = format!("Set by {from}, which decides before the settings file");
            let note = NSTextField::labelWithString(&ns(&note), mtm);
            note.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            note.setFrame(rect(115.0, y - 18.0, 365.0, 16.0));
            view.addSubview(&note);
        }
        field
    };
    let entries: Vec<Retained<NSTextField>> = (fields.iter().enumerate())
        .map(|(i, f)| row(142.0 - 50.0 * i as f64, f, if i == 0 { 265.0 } else { 365.0 }))
        .collect();
    let choose = unsafe {
        NSButton::buttonWithTitle_target_action(&ns("Choose…"), Some(target), Some(sel!(chooseRoot:)), mtm)
    };
    choose.setFrame(rect(384.0, 140.0, 96.0, 28.0));
    choose.setEnabled(fields[0].fixed.is_none());
    view.addSubview(&choose);
    alert.setAccessoryView(Some(&view));
    ROOT_FIELD.set(Some(entries[0].clone()));
    let saved = alert.runModal() == NSAlertFirstButtonReturn;
    ROOT_FIELD.set(None);
    saved.then(|| std::array::from_fn(|i| entries[i].stringValue().to_string()))
}

fn clicked(delegate: &Delegate, button: Button) {
    if button == Button::Settings {
        let Some(fields) = with_app(|app| app.settings()).flatten() else {
            return;
        };
        if let Some(values) = settings_dialog(delegate, &fields) {
            with_app(|app| app.save_settings(&values));
        }
        return;
    }
    if button == Button::Remove {
        let Some(name) = with_app(|app| app.selected()).flatten() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else { return };
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&format!("Remove {name}?")));
        alert.addButtonWithTitle(&NSString::from_str("Remove"));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        if alert.runModal() != NSAlertFirstButtonReturn {
            return;
        }
    }
    with_app(|app| app.clicked(button));
}

#[repr(C)]
struct DispatchQueue([u8; 0]);

unsafe extern "C" {
    static _dispatch_main_q: DispatchQueue;
    fn dispatch_async_f(queue: *const DispatchQueue, context: *mut c_void, work: extern "C" fn(*mut c_void));
}

extern "C" fn wake_up(_: *mut c_void) {
    if with_app(App::wake_up).is_none() {
        wake();
    }
}

fn wake() {
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, std::ptr::null_mut(), wake_up) };
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn menu(app: &NSApplication, mtm: MainThreadMarker) {
    let bar = NSMenu::new(mtm);
    let item = NSMenuItem::new(mtm);
    let sub = NSMenu::new(mtm);
    let quit = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&format!("Quit {TITLE}")),
            Some(sel!(terminate:)),
            &NSString::from_str("q"),
        )
    };
    sub.addItem(&quit);
    item.setSubmenu(Some(&sub));
    bar.addItem(&item);
    app.setMainMenu(Some(&bar));
}

pub fn run(config: Config) -> Result<()> {
    let mtm = MainThreadMarker::new().context("gui must run on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    menu(&app, mtm);

    let (width, height) = (640.0, 480.0);
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, width, height),
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(TITLE));
    window.setContentMinSize(NSSize::new(560.0, 420.0));
    let content = window.contentView().context("the window has no content view")?;
    let add = |view: &NSView, frame: NSRect, mask: NSAutoresizingMaskOptions| {
        view.setFrame(frame);
        view.setAutoresizingMask(mask);
        content.addSubview(view);
    };
    let wide = NSAutoresizingMaskOptions::ViewWidthSizable;
    let bottom = NSAutoresizingMaskOptions::ViewMaxYMargin;
    let top = NSAutoresizingMaskOptions::ViewMinYMargin;
    let inner = width - 24.0;

    let (right, tall) = (180.0, NSAutoresizingMaskOptions::ViewHeightSizable);
    let (left, x2, after) = (
        inner - right - 12.0,
        width - 12.0 - right,
        NSAutoresizingMaskOptions::ViewMinXMargin,
    );
    let current = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    current.setFont(Some(&NSFont::boldSystemFontOfSize(15.0)));
    add(&current, rect(12.0, height - 36.0, inner - 120.0, 22.0), wide | top);
    let label = NSTextField::labelWithString(&NSString::from_str("Installed versions"), mtm);
    add(&label, rect(12.0, height - 64.0, left, 18.0), wide | top);
    let label = NSTextField::labelWithString(&NSString::from_str("Programs"), mtm);
    add(&label, rect(x2, height - 64.0, right, 18.0), after | top);
    let target: &AnyObject = &delegate;
    let list = |tag: NSInteger, x: f64, w: f64, mask: NSAutoresizingMaskOptions| {
        let table = NSTableView::new(mtm);
        if tag == 1 {
            let icons = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &NSString::from_str("icon"));
            icons.setWidth(24.0);
            icons.setResizingMask(objc2_app_kit::NSTableColumnResizingOptions::NoResizing);
            let cell = NSImageCell::new(mtm);
            cell.setImageScaling(NSImageScaling::ScaleProportionallyDown);
            unsafe { icons.setDataCell(&cell) };
            table.addTableColumn(&icons);
        }
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &NSString::from_str("name"));
        column.setResizingMask(objc2_app_kit::NSTableColumnResizingOptions::AutoresizingMask);
        table.addTableColumn(&column);
        table.setHeaderView(None);
        table.setRowHeight(24.0);
        table.setColumnAutoresizingStyle(
            objc2_app_kit::NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle,
        );
        table.setTag(tag);
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*delegate)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }
        let scroll = NSScrollView::new(mtm);
        scroll.setDocumentView(Some(&table));
        scroll.setHasVerticalScroller(true);
        scroll.setBorderType(NSBorderType::BezelBorder);
        add(&scroll, rect(x, 176.0, w, height - 176.0 - 68.0), mask | tall);
        table
    };
    let table = list(0, 12.0, left, wide);
    let programs = list(1, x2, right, after);
    unsafe {
        programs.setTarget(Some(target));
        programs.setDoubleAction(Some(sel!(start:)));
    }

    let buttons: Vec<Retained<NSButton>> = (BUTTONS.iter().enumerate())
        .map(|(i, (_, title))| {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(target),
                    Some(sel!(clicked:)),
                    mtm,
                )
            };
            b.setTag(i as NSInteger);
            b
        })
        .collect();
    add(&buttons[1], rect(8.0, 138.0, 136.0, 32.0), bottom);
    add(&buttons[2], rect(144.0, 138.0, 136.0, 32.0), bottom);
    add(&buttons[3], rect(x2 - 4.0, 138.0, right + 8.0, 32.0), after | bottom);
    add(
        &buttons[4],
        rect(width - 126.0, height - 40.0, 120.0, 32.0),
        after | top,
    );
    let label = NSTextField::labelWithString(&NSString::from_str("Channel and build"), mtm);
    add(&label, rect(12.0, 112.0, inner - 210.0, 18.0), wide | bottom);
    let cli = unsafe {
        NSButton::checkboxWithTitle_target_action(&NSString::from_str("Command-line tools only"), None, None, mtm)
    };
    add(
        &cli,
        rect(width - 212.0, 110.0, 200.0, 22.0),
        NSAutoresizingMaskOptions::ViewMinXMargin | bottom,
    );
    let popup = || {
        let popup = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), rect(0.0, 0.0, 0.0, 0.0), false);
        unsafe {
            popup.setTarget(Some(target));
            popup.setAction(Some(sel!(changed:)));
        }
        popup
    };
    let (channels, builds) = (popup(), popup());
    add(&channels, rect(10.0, 80.0, 146.0, 28.0), bottom);
    add(&builds, rect(160.0, 80.0, inner - 160.0 - 150.0, 28.0), wide | bottom);
    add(
        &buttons[0],
        rect(width - 166.0, 78.0, 160.0, 32.0),
        NSAutoresizingMaskOptions::ViewMinXMargin | bottom,
    );
    let progress = NSProgressIndicator::new(mtm);
    progress.setIndeterminate(false);
    progress.setMinValue(0.0);
    progress.setMaxValue(1.0);
    add(&progress, rect(12.0, 58.0, inner, 16.0), wide | bottom);
    let status = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
    status.setSelectable(true);
    add(&status, rect(12.0, 12.0, inner, 38.0), wide | bottom);

    let view = Mac {
        delegate: delegate.clone(),
        current,
        table,
        programs,
        channels,
        builds,
        cli,
        buttons,
        progress,
        status,
    };
    view.set_progress(None);
    App::install(Box::new(view), config, wake);
    window.center();
    window.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    app.run();
    drop(delegate);
    Ok(())
}
