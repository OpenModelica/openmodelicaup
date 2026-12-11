//! The window with AppKit.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;

use anyhow::{Context, Result};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBorderType, NSButton, NSControl, NSControlTextEditingDelegate,
    NSMenu, NSMenuItem, NSPopUpButton, NSProgressIndicator, NSScrollView, NSTableColumn, NSTableView,
    NSTableViewDataSource, NSTableViewDelegate, NSTextField, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    NSIndexSet, NSInteger, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use super::{App, BUTTONS, Button, TITLE, View, with_app};

#[derive(Default)]
struct Rows(RefCell<Vec<Retained<NSString>>>);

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
        fn rows(&self, _table: &NSTableView) -> NSInteger {
            self.ivars().0.borrow().len() as NSInteger
        }

        #[unsafe(method_id(tableView:objectValueForTableColumn:row:))]
        fn value(&self, _table: &NSTableView, _column: Option<&NSTableColumn>, row: NSInteger) -> Option<Retained<AnyObject>> {
            let rows = self.ivars().0.borrow();
            let row = usize::try_from(row).ok().and_then(|i| rows.get(i));
            row.map(|r| Retained::into_super(Retained::into_super(r.clone())))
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
                clicked(*button);
            }
        }

        #[unsafe(method(changed:))]
        fn changed(&self, _sender: &AnyObject) {
            with_app(App::selection_changed);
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
    table: Retained<NSTableView>,
    channels: Retained<NSPopUpButton>,
    buttons: Vec<Retained<NSButton>>,
    progress: Retained<NSProgressIndicator>,
    status: Retained<NSTextField>,
}

impl View for Mac {
    fn set_versions(&self, rows: &[String], selected: Option<usize>) {
        *self.delegate.ivars().0.borrow_mut() = rows.iter().map(|r| NSString::from_str(r)).collect();
        self.table.reloadData();
        match selected {
            Some(i) => self
                .table
                .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(i), false),
            None => unsafe { self.table.deselectAll(None) },
        }
    }

    fn set_channels(&self, rows: &[String], selected: Option<usize>) {
        self.channels.removeAllItems();
        for row in rows {
            self.channels.addItemWithTitle(&NSString::from_str(row));
        }
        self.channels.selectItemAtIndex(selected.map_or(-1, |i| i as NSInteger));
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

fn clicked(button: Button) {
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

pub fn run(root: PathBuf, index: String) -> Result<()> {
    let mtm = MainThreadMarker::new().context("gui must run on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    menu(&app, mtm);

    let (width, height) = (560.0, 460.0);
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
    window.setContentMinSize(NSSize::new(480.0, 400.0));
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

    let label = NSTextField::labelWithString(&NSString::from_str("Installed versions"), mtm);
    add(&label, rect(12.0, height - 30.0, inner, 18.0), wide | top);
    let table = NSTableView::new(mtm);
    let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &NSString::from_str("version"));
    column.setResizingMask(objc2_app_kit::NSTableColumnResizingOptions::AutoresizingMask);
    table.addTableColumn(&column);
    table.setHeaderView(None);
    table.setColumnAutoresizingStyle(
        objc2_app_kit::NSTableViewColumnAutoresizingStyle::FirstColumnOnlyAutoresizingStyle,
    );
    unsafe {
        table.setDataSource(Some(ProtocolObject::from_ref(&*delegate)));
        table.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    }
    let scroll = NSScrollView::new(mtm);
    scroll.setDocumentView(Some(&table));
    scroll.setHasVerticalScroller(true);
    scroll.setBorderType(NSBorderType::BezelBorder);
    add(
        &scroll,
        rect(12.0, 176.0, inner, height - 176.0 - 36.0),
        wide | NSAutoresizingMaskOptions::ViewHeightSizable,
    );

    let target: &AnyObject = &delegate;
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
    for (i, b) in buttons[1..].iter().enumerate() {
        add(b, rect(8.0 + 136.0 * i as f64, 138.0, 136.0, 32.0), bottom);
    }
    let label = NSTextField::labelWithString(&NSString::from_str("Channel"), mtm);
    add(&label, rect(12.0, 112.0, inner, 18.0), wide | bottom);
    let channels = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), rect(0.0, 0.0, 0.0, 0.0), false);
    unsafe {
        channels.setTarget(Some(target));
        channels.setAction(Some(sel!(changed:)));
    }
    add(&channels, rect(10.0, 80.0, inner - 160.0, 28.0), wide | bottom);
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
        table,
        channels,
        buttons,
        progress,
        status,
    };
    view.set_progress(None);
    App::install(Box::new(view), root, index, wake);
    window.center();
    window.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    app.run();
    drop(delegate);
    Ok(())
}
