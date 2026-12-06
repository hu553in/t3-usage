mod client;
mod usage;

use std::cell::{Cell, OnceCell, RefCell};
use std::f64::consts::TAU;

use client::{ClientHandle, UiUpdate};
use dispatch2::DispatchQueue;
use jiff::Timestamp;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_quartz_core::{
    CAKeyframeAnimation, CAMediaTiming, CATransform3D, NSValueCATransform3DAdditions,
    kCAAnimationLinear,
};
use usage::{FormattedLine, UsageState};

const MIN_WIDTH: f64 = 260.0;
const MAX_WIDTH: f64 = 520.0;
const SCROLLBAR_GUTTER: f64 = 16.0;
const PAD: f64 = 12.0;
const TOP_PAD: f64 = 8.0;
const RIGHT_PAD: f64 = 10.0;
const TOP_GAP: f64 = 2.0;
const GAP: f64 = 6.0;
const ICON_BUTTON_SIZE: f64 = 22.0;
const ICON_BUTTON_GAP: f64 = 2.0;
// Geometric center of the circular arc in 12pt `arrow.clockwise` inside a 22x22 borderless button
// (bottom-up superlayer coords; keeps layer anchorPoint/position untouched by AppKit).
const SPIN_PIVOT_X: f64 = 10.5;
const SPIN_PIVOT_Y: f64 = 10.0;
const SPIN_STEPS: usize = 36;
const MIN_HEIGHT: f64 = 90.0;
const MIN_TEXT_HEIGHT: f64 = 36.0;
const SCREEN_MARGIN: f64 = 48.0;
const CLOCK_TICK_SECS: f64 = 30.0;

struct IconButtonState {
    hovered: Cell<bool>,
    spinning: Cell<bool>,
    destructive: bool,
}

define_class!(
    #[unsafe(super(NSButton, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = IconButtonState]
    struct IconButton;

    impl IconButton {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            self.ivars().hovered.set(true);
            self.update_tint();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.ivars().hovered.set(false);
            self.update_tint();
        }
    }
);

impl IconButton {
    fn new(
        mtm: MainThreadMarker,
        symbol: &NSString,
        label: &NSString,
        destructive: bool,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(IconButtonState {
            hovered: Cell::new(false),
            spinning: Cell::new(false),
            destructive,
        });
        let button: Retained<Self> = unsafe {
            msg_send![super(this), initWithFrame: rect(0.0, 0.0, ICON_BUTTON_SIZE, ICON_BUTTON_SIZE)]
        };
        button.setTitle(ns_string!(""));
        button.setBordered(false);
        button.setImagePosition(NSCellImagePosition::ImageOnly);
        button.setToolTip(Some(label));
        if let Some(icon) = symbol_icon(symbol, label) {
            button.setImage(Some(&icon));
        }
        button.setWantsLayer(true);
        button.update_tint();

        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                rect(0.0, 0.0, ICON_BUTTON_SIZE, ICON_BUTTON_SIZE),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&button),
                None,
            )
        };
        button.addTrackingArea(&area);
        button
    }

    fn update_tint(&self) {
        let state = self.ivars();
        let active = state.hovered.get() && !state.spinning.get();
        let color = if state.destructive {
            if active {
                NSColor::systemRedColor()
            } else {
                NSColor::systemRedColor().colorWithAlphaComponent(0.65)
            }
        } else if active {
            NSColor::labelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        self.setContentTintColor(Some(&color));
    }

    fn reset_hover(&self) {
        self.ivars().hovered.set(false);
        self.update_tint();
    }

    fn set_refreshing(&self, refreshing: bool) {
        self.setEnabled(!refreshing);
        if self.ivars().spinning.replace(refreshing) != refreshing {
            self.update_tint();
            self.sync_spin();
        }
    }

    fn sync_spin(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let key = ns_string!("spin");
        if self.ivars().spinning.get() {
            let anim = spin_animation();
            layer.addAnimation_forKey(&anim, Some(key));
        } else {
            layer.removeAnimationForKey(key);
        }
    }
}

fn spin_animation() -> Retained<CAKeyframeAnimation> {
    let frames: Vec<Retained<AnyObject>> = (0..=SPIN_STEPS)
        .map(|i| {
            let angle = -TAU * (i as f64) / (SPIN_STEPS as f64);
            let t = CATransform3D::new_translation(SPIN_PIVOT_X, SPIN_PIVOT_Y, 0.0)
                .rotate(angle, 0.0, 0.0, 1.0)
                .translate(-SPIN_PIVOT_X, -SPIN_PIVOT_Y, 0.0);
            let value = unsafe { NSValue::valueWithCATransform3D(t) };
            Retained::into_super(Retained::into_super(value))
        })
        .collect();
    let values = NSArray::from_retained_slice(&frames);
    let anim = CAKeyframeAnimation::animationWithKeyPath(Some(ns_string!("transform")));
    unsafe {
        anim.setValues(Some(&values));
        anim.setCalculationMode(kCAAnimationLinear);
    }
    anim.setDuration(0.8);
    anim.setRepeatCount(f32::INFINITY);
    anim.setRemovedOnCompletion(false);
    anim
}

struct PopoverUi {
    popover: Retained<NSPopover>,
    scroll_view: Retained<NSScrollView>,
    text_view: Retained<NSTextView>,
    error_label: Retained<NSTextField>,
    refresh_button: Retained<IconButton>,
    quit_button: Retained<IconButton>,
}

struct App {
    status: OnceCell<Retained<NSStatusItem>>,
    popover_ui: OnceCell<PopoverUi>,
    client: RefCell<Option<ClientHandle>>,
    usage: RefCell<UsageState>,
    last_lines: RefCell<Vec<FormattedLine>>,
    last_data_width: Cell<f64>,
    last_error: RefCell<Option<String>>,
    refreshing: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = App]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish(&self, _: &NSNotification) {
            let mtm = self.mtm();
            let state = self.ivars();
            let status = state.status.get_or_init(|| {
                NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength)
            });
            if let Some(button) = status.button(mtm) {
                if let Some(icon) = NSApplication::sharedApplication(mtm).applicationIconImage() {
                    let icon = icon.copy();
                    icon.setSize(NSSize::new(18., 18.));
                    icon.setAccessibilityDescription(Some(ns_string!("T3Usage")));
                    button.setImage(Some(&icon));
                    button.setImagePosition(NSCellImagePosition::ImageLeading);
                }
                button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
                unsafe {
                    button.setTarget(Some(self));
                    button.setAction(Some(sel!(statusClicked:)));
                }
            }

            let _ = state.popover_ui.get_or_init(|| self.make_popover());

            match ClientHandle::start(|update| {
                DispatchQueue::main().exec_async(move || {
                    let mtm = MainThreadMarker::new().expect("main dispatch queue");
                    if let Some(app) = NSApplication::sharedApplication(mtm)
                        .delegate()
                        .and_then(|delegate| delegate.downcast::<Delegate>().ok())
                    {
                        app.apply_update(update);
                    }
                });
            }) {
                Ok(handle) => {
                    *state.client.borrow_mut() = Some(handle);
                }
                Err(err) => {
                    *state.last_error.borrow_mut() = Some(err);
                }
            }

            self.render();

            unsafe {
                let timer = NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                    CLOCK_TICK_SECS,
                    self,
                    sel!(clockTick:),
                    None,
                    true,
                );
                NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            }
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _: &NSNotification) {
            if let Some(mut handle) = self.ivars().client.borrow_mut().take() {
                handle.shutdown();
            }
        }
    }

    impl Delegate {
        #[unsafe(method(statusClicked:))]
        fn status_clicked(&self, _: &NSStatusBarButton) {
            let mtm = self.mtm();
            let Some(status) = self.ivars().status.get() else {
                return;
            };
            let Some(button) = status.button(mtm) else {
                return;
            };
            let Some(ui) = self.ivars().popover_ui.get() else {
                return;
            };

            if ui.popover.isShown() {
                unsafe { ui.popover.performClose(None) };
            } else {
                ui.refresh_button.reset_hover();
                ui.quit_button.reset_hover();
                self.render();
                // Activating ensures NSPopoverBehavior::Transient dismisses on outside clicks.
                #[allow(deprecated)]
                NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
                ui.popover.showRelativeToRect_ofView_preferredEdge(
                    button.bounds(),
                    &button,
                    NSRectEdge::MinY,
                );
                if self.ivars().refreshing.get() {
                    ui.refresh_button.sync_spin();
                }
            }
        }

        #[unsafe(method(refreshClicked:))]
        fn refresh_clicked(&self, _: &NSButton) {
            let state = self.ivars();
            {
                let client = state.client.borrow();
                let Some(handle) = client.as_ref() else {
                    return;
                };
                handle.refresh();
            }
            state.refreshing.set(true);
            self.render();
        }

        #[unsafe(method(clockTick:))]
        fn clock_tick(&self, _: &NSTimer) {
            if self
                .ivars()
                .popover_ui
                .get()
                .is_some_and(|ui| ui.popover.isShown())
            {
                self.render();
            }
        }
    }
);

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn symbol_icon(symbol: &NSString, label: &NSString) -> Option<Retained<NSImage>> {
    let base = NSImage::imageWithSystemSymbolName_accessibilityDescription(symbol, Some(label))?;
    let config = unsafe {
        NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
            12.0,
            NSFontWeightRegular,
            NSImageSymbolScale::Medium,
        )
    };
    let icon = base.imageWithSymbolConfiguration(&config).unwrap_or(base);
    icon.setTemplate(true);
    Some(icon)
}

fn measure_data_width(lines: &[FormattedLine]) -> f64 {
    let regular = unsafe { NSFont::monospacedSystemFontOfSize_weight(12.0, NSFontWeightRegular) };
    let attrs = unsafe {
        NSDictionary::<NSAttributedStringKey, AnyObject>::from_slices(
            &[NSFontAttributeName],
            &[regular.as_ref()],
        )
    };
    lines
        .iter()
        .filter(|line| !line.bold && !line.text.is_empty())
        .map(|line| unsafe {
            NSString::from_str(&line.text)
                .sizeWithAttributes(Some(&attrs))
                .width
                .ceil()
        })
        .fold(0.0_f64, f64::max)
}

fn build_attributed_text(lines: &[FormattedLine]) -> Retained<NSMutableAttributedString> {
    let regular = unsafe { NSFont::monospacedSystemFontOfSize_weight(12.0, NSFontWeightRegular) };
    let bold = unsafe { NSFont::monospacedSystemFontOfSize_weight(12.0, NSFontWeightBold) };
    let color = NSColor::labelColor();
    let regular_attrs = unsafe {
        NSDictionary::<NSAttributedStringKey, AnyObject>::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[regular.as_ref(), color.as_ref()],
        )
    };
    let bold_attrs = unsafe {
        NSDictionary::<NSAttributedStringKey, AnyObject>::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[bold.as_ref(), color.as_ref()],
        )
    };
    let out = NSMutableAttributedString::new();
    for (idx, line) in lines.iter().enumerate() {
        let text = if idx + 1 < lines.len() {
            format!("{}\n", line.text)
        } else {
            line.text.clone()
        };
        let attrs = if line.bold {
            &bold_attrs
        } else {
            &regular_attrs
        };
        let chunk = unsafe {
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                &NSString::from_str(&text),
                Some(attrs),
            )
        };
        out.appendAttributedString(&chunk);
    }
    out
}

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(App {
            status: OnceCell::new(),
            popover_ui: OnceCell::new(),
            client: RefCell::default(),
            usage: RefCell::default(),
            last_lines: RefCell::default(),
            last_data_width: Cell::new(0.0),
            last_error: RefCell::default(),
            refreshing: Cell::new(false),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn make_popover(&self) -> PopoverUi {
        let mtm = self.mtm();
        let inner_w = MIN_WIDTH - 2.0 * PAD;

        let root = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, MIN_WIDTH, 160.0));
        // NSPopover owns root's frame origin; explicit subview frames handle resizing.
        root.setAutoresizesSubviews(false);

        let refresh_button = IconButton::new(
            mtm,
            ns_string!("arrow.clockwise"),
            ns_string!("Refresh"),
            false,
        );
        unsafe {
            refresh_button.setTarget(Some(self));
            refresh_button.setAction(Some(sel!(refreshClicked:)));
        }
        root.addSubview(&refresh_button);

        let quit_button = IconButton::new(mtm, ns_string!("power"), ns_string!("Quit"), true);
        unsafe {
            quit_button.setTarget(None);
            quit_button.setAction(Some(sel!(terminate:)));
        }
        root.addSubview(&quit_button);

        let scroll_view =
            NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(PAD, PAD, inner_w, 100.0));
        scroll_view.setHasVerticalScroller(true);
        scroll_view.setHasHorizontalScroller(false);
        scroll_view.setAutohidesScrollers(true);
        scroll_view.setDrawsBackground(false);
        scroll_view.setBorderType(NSBorderType::NoBorder);

        let text_view =
            NSTextView::initWithFrame(NSTextView::alloc(mtm), rect(0.0, 0.0, inner_w, 100.0));
        text_view.setEditable(false);
        text_view.setSelectable(true);
        text_view.setDrawsBackground(false);
        text_view.setHorizontallyResizable(false);
        text_view.setVerticallyResizable(true);
        text_view.setMinSize(NSSize::new(0.0, 0.0));
        text_view.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
        text_view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        text_view.setTextContainerInset(NSSize::new(0.0, 2.0));
        unsafe {
            if let Some(container) = text_view.textContainer() {
                container.setLineFragmentPadding(0.0);
                container.setContainerSize(NSSize::new(inner_w, f64::MAX));
                container.setWidthTracksTextView(true);
            }
        }
        scroll_view.setDocumentView(Some(&text_view));
        root.addSubview(&scroll_view);

        let error_label = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
        error_label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        error_label.setTextColor(Some(&NSColor::systemRedColor()));
        error_label.setSelectable(true);
        error_label.setHidden(true);
        root.addSubview(&error_label);

        let controller = NSViewController::new(mtm);
        controller.setView(&root);

        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        popover.setContentViewController(Some(&controller));
        popover.setContentSize(NSSize::new(MIN_WIDTH, 160.0));

        PopoverUi {
            popover,
            scroll_view,
            text_view,
            error_label,
            refresh_button,
            quit_button,
        }
    }

    fn apply_update(&self, update: UiUpdate) {
        let state = self.ivars();
        *state.usage.borrow_mut() = update.state;
        *state.last_error.borrow_mut() = update.error;
        state.refreshing.set(update.refreshing);
        self.render();
    }

    fn max_popover_size(&self) -> NSSize {
        let mtm = self.mtm();
        let screen = self
            .ivars()
            .status
            .get()
            .and_then(|s| s.button(mtm))
            .and_then(|b| b.window())
            .and_then(|w| w.screen())
            .or_else(|| NSScreen::mainScreen(mtm));
        screen.map_or(NSSize::new(MAX_WIDTH, 700.0), |s| {
            let frame = s.visibleFrame().size;
            NSSize::new(
                (frame.width - SCREEN_MARGIN).clamp(MIN_WIDTH, MAX_WIDTH),
                (frame.height - SCREEN_MARGIN).max(240.0),
            )
        })
    }

    fn render(&self) {
        let Some(ui) = self.ivars().popover_ui.get() else {
            return;
        };
        let state = self.ivars();
        let max_size = self.max_popover_size();

        let lines = state.usage.borrow().formatted_lines(Timestamp::now());
        if *state.last_lines.borrow() != lines {
            state.last_data_width.set(measure_data_width(&lines));
            let attr = build_attributed_text(&lines);
            unsafe {
                if let Some(storage) = ui.text_view.textStorage() {
                    storage.setAttributedString(&attr);
                }
            }
            *state.last_lines.borrow_mut() = lines;
        }
        let popover_w = (state.last_data_width.get() + 2.0 * PAD + SCROLLBAR_GUTTER)
            .clamp(MIN_WIDTH, max_size.width);
        let inner_w = popover_w - 2.0 * PAD;

        let text_height = unsafe {
            if let (Some(layout), Some(container)) =
                (ui.text_view.layoutManager(), ui.text_view.textContainer())
            {
                container.setContainerSize(NSSize::new(inner_w, f64::MAX));
                layout.ensureLayoutForTextContainer(&container);
                let used = layout.usedRectForTextContainer(&container);
                let inset = ui.text_view.textContainerInset();
                (used.size.height + inset.height * 2.0 + 6.0).ceil()
            } else {
                MIN_TEXT_HEIGHT
            }
        };

        let max_h = max_size.height;
        let header_h = TOP_PAD + ICON_BUTTON_SIZE + TOP_GAP;
        let max_error_h = (max_h - header_h - MIN_TEXT_HEIGHT - PAD - GAP).clamp(0.0, 120.0);

        let error_text = state.last_error.borrow().clone();
        let error_height = if let Some(err) = &error_text {
            let err_str = NSString::from_str(err);
            if ui.error_label.stringValue() != err_str {
                ui.error_label.setStringValue(&err_str);
            }
            ui.error_label.setHidden(false);
            ui.error_label
                .sizeThatFits(NSSize::new(inner_w, max_error_h))
                .height
                .ceil()
                .min(max_error_h)
        } else {
            if !ui.error_label.isHidden() {
                ui.error_label.setStringValue(ns_string!(""));
                ui.error_label.setHidden(true);
            }
            0.0
        };

        ui.refresh_button.set_refreshing(state.refreshing.get());

        let scroll_bottom = if error_text.is_some() {
            PAD + error_height + GAP
        } else {
            PAD
        };

        let desired_h = scroll_bottom + text_height.max(MIN_TEXT_HEIGHT) + header_h;
        let total_h = desired_h.clamp(MIN_HEIGHT, max_h);
        let scroll_h = (total_h - scroll_bottom - header_h).max(MIN_TEXT_HEIGHT);

        let quit_x = popover_w - RIGHT_PAD - ICON_BUTTON_SIZE;
        let refresh_x = quit_x - ICON_BUTTON_GAP - ICON_BUTTON_SIZE;
        let btn_y = total_h - TOP_PAD - ICON_BUTTON_SIZE;

        ui.popover.setContentSize(NSSize::new(popover_w, total_h));
        ui.refresh_button
            .setFrame(rect(refresh_x, btn_y, ICON_BUTTON_SIZE, ICON_BUTTON_SIZE));
        ui.quit_button
            .setFrame(rect(quit_x, btn_y, ICON_BUTTON_SIZE, ICON_BUTTON_SIZE));
        if error_text.is_some() {
            ui.error_label
                .setFrame(rect(PAD, PAD, inner_w, error_height));
        }
        ui.scroll_view
            .setFrame(rect(PAD, scroll_bottom, inner_w, scroll_h));
        let content_w = ui.scroll_view.contentSize().width;
        let doc_w = if content_w > 0.0 { content_w } else { inner_w };
        ui.text_view
            .setFrame(rect(0.0, 0.0, doc_w, text_height.max(scroll_h)));
        if (doc_w - inner_w).abs() > 0.5 {
            unsafe {
                if let Some(container) = ui.text_view.textContainer() {
                    container.setContainerSize(NSSize::new(doc_w, f64::MAX));
                }
            }
        }
    }
}

pub fn run() {
    let mtm = MainThreadMarker::new().expect("AppKit runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
