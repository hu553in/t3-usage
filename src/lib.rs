mod client;
mod usage;

use std::cell::{Cell, OnceCell, RefCell};
use std::f64::consts::TAU;

use client::{ClientHandle, ConnectionStatus, ConnectionUiState, UiUpdate};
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
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use usage::{UsageState, UsageView};

const MIN_WIDTH: f64 = 260.0;
const MAX_WIDTH: f64 = 520.0;
const PAD: f64 = 12.0;
const TOP_PAD: f64 = 8.0;
const RIGHT_PAD: f64 = 10.0;
const SCROLL_RIGHT_PAD: f64 = 2.0;
const LEGACY_SCROLLER_GAP: f64 = 6.0;
const TOP_GAP: f64 = 4.0;
const GAP: f64 = 6.0;
const HEADER_ROW_GAP: f64 = 6.0;
const ROW_GAP: f64 = 4.0;
const SECTION_SEP_GAP: f64 = 10.0;
const COL_GAP: f64 = 14.0;
const ICON_BUTTON_SIZE: f64 = 22.0;
const ICON_BUTTON_GAP: f64 = 2.0;
const STATUS_BUTTON_GAP: f64 = 6.0;
const DIALOG_BUTTON_MIN_WIDTH: f64 = 56.0;
const SETTINGS_SPACING: f64 = 8.0;
// The arrowhead counts toward the symbol height, so the ring needs a larger point size.
const REFRESH_ICON_SIZE: f64 = 14.0;
const SETTINGS_ICON_SIZE: f64 = 12.0;
const QUIT_ICON_SIZE: f64 = 12.0;
const SPIN_PIVOT: f64 = ICON_BUTTON_SIZE / 2.0;
const SPIN_STEPS: usize = 36;
const MIN_HEIGHT: f64 = 90.0;
const MIN_CONTENT_HEIGHT: f64 = 36.0;
const SCREEN_MARGIN: f64 = 48.0;
const CLOCK_TICK_SECS: f64 = 30.0;

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct FlippedView;

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FlippedView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] }
    }
}

struct IconButtonState {
    hovered: Cell<bool>,
    active: Cell<bool>,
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
        label: &NSString,
        icon: Option<&NSImage>,
        destructive: bool,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(IconButtonState {
            hovered: Cell::new(false),
            active: Cell::new(false),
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
        button.setAccessibilityLabel(Some(label));
        button.setImage(icon);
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
        let active = (state.hovered.get() || state.active.get())
            && self.isEnabled()
            && !state.spinning.get();
        let color = if state.destructive {
            NSColor::systemRedColor()
        } else if active {
            NSColor::labelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        self.setContentTintColor(Some(&color));
        self.setAlphaValue(if state.destructive && !active {
            0.65
        } else {
            1.0
        });
    }

    fn set_active(&self, active: bool, label: &NSString) {
        if self.ivars().active.replace(active) != active {
            self.setToolTip(Some(label));
            self.setAccessibilityLabel(Some(label));
            self.update_tint();
        }
    }

    fn reset_hover(&self) {
        self.ivars().hovered.set(false);
        self.update_tint();
    }

    fn set_refreshing(&self, enabled: bool, refreshing: bool) {
        let next_enabled = enabled && !refreshing;
        let enabled_changed = self.isEnabled() != next_enabled;
        self.setEnabled(next_enabled);
        let spin_changed = self.ivars().spinning.replace(refreshing) != refreshing;
        if enabled_changed || spin_changed {
            self.update_tint();
        }
        if spin_changed {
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
            let t = CATransform3D::new_translation(SPIN_PIVOT, SPIN_PIVOT, 0.0)
                .rotate(angle, 0.0, 0.0, 1.0)
                .translate(-SPIN_PIVOT, -SPIN_PIVOT, 0.0);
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
    document_view: Retained<FlippedView>,
    error_scroll: Retained<NSScrollView>,
    error_label: Retained<NSTextField>,
    settings_view: Retained<NSView>,
    launch_at_login_checkbox: Retained<NSButton>,
    settings_error_label: Retained<NSTextField>,
    settings_cancel_button: Retained<NSButton>,
    settings_save_button: Retained<NSButton>,
    status_label: Retained<NSTextField>,
    refresh_button: Retained<IconButton>,
    settings_button: Retained<IconButton>,
    quit_button: Retained<IconButton>,
}

struct CachedLayout {
    view: UsageView,
    max_width: f64,
    max_height: f64,
    error_text: Option<String>,
    legacy_scroller_w: f64,
    right_pad: f64,
    popover_width: f64,
    content_height: f64,
}

struct SettingsState {
    initial_launch_at_login: bool,
    error: Option<String>,
}

struct App {
    status: OnceCell<Retained<NSStatusItem>>,
    popover_ui: OnceCell<PopoverUi>,
    client: RefCell<Option<ClientHandle>>,
    usage: RefCell<UsageState>,
    last_layout: RefCell<Option<CachedLayout>>,
    last_error: RefCell<Option<String>>,
    connection: Cell<ConnectionUiState>,
    settings: RefCell<Option<SettingsState>>,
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
                    state
                        .connection
                        .set(ConnectionUiState::with_status(ConnectionStatus::Offline));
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
            let state = self.ivars();
            let Some(status) = state.status.get() else {
                return;
            };
            let Some(button) = status.button(mtm) else {
                return;
            };
            let Some(ui) = state.popover_ui.get() else {
                return;
            };

            if ui.popover.isShown() {
                unsafe { ui.popover.performClose(None) };
            } else {
                *state.settings.borrow_mut() = None;
                ui.refresh_button.reset_hover();
                ui.settings_button.reset_hover();
                ui.quit_button.reset_hover();
                self.render();
                // Activating ensures NSPopoverBehavior::Transient dismisses on outside clicks.
                // activate() requires macOS 14; the bundle also supports macOS 13 Ventura.
                #[allow(deprecated)]
                NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
                ui.popover.showRelativeToRect_ofView_preferredEdge(
                    button.bounds(),
                    &button,
                    NSRectEdge::MinY,
                );
                if state.connection.get().refreshing {
                    ui.refresh_button.sync_spin();
                }
            }
        }

        #[unsafe(method(refreshClicked:))]
        fn refresh_clicked(&self, _: &NSButton) {
            let state = self.ivars();
            let Some(seq) = state.client.borrow().as_ref().and_then(ClientHandle::refresh) else {
                return;
            };
            let mut conn = state.connection.get();
            conn.start_manual_refresh(seq);
            state.connection.set(conn);
            self.render();
        }

        #[unsafe(method(settingsClicked:))]
        fn settings_clicked(&self, _: &NSButton) {
            let state = self.ivars();
            let open = state.settings.borrow().is_none();
            if open {
                let enabled = launch_at_login_enabled();
                if let Some(ui) = state.popover_ui.get() {
                    ui.launch_at_login_checkbox.setState(isize::from(enabled));
                }
                *state.settings.borrow_mut() = Some(SettingsState {
                    initial_launch_at_login: enabled,
                    error: None,
                });
            } else {
                *state.settings.borrow_mut() = None;
            }
            self.render();
        }

        #[unsafe(method(settingsCancelClicked:))]
        fn settings_cancel_clicked(&self, _: &NSButton) {
            *self.ivars().settings.borrow_mut() = None;
            self.render();
        }

        #[unsafe(method(settingsCheckboxChanged:))]
        fn settings_checkbox_changed(&self, _: &NSButton) {
            let cleared = self
                .ivars()
                .settings
                .borrow_mut()
                .as_mut()
                .is_some_and(|settings| settings.error.take().is_some());
            if cleared {
                self.render();
            }
        }

        #[unsafe(method(settingsSaveClicked:))]
        fn settings_save_clicked(&self, _: &NSButton) {
            let state = self.ivars();
            let Some(ui) = state.popover_ui.get() else {
                return;
            };
            let Some(initial) = state
                .settings
                .borrow()
                .as_ref()
                .map(|settings| settings.initial_launch_at_login)
            else {
                return;
            };
            let desired = ui.launch_at_login_checkbox.state() != 0;
            if desired == initial {
                *state.settings.borrow_mut() = None;
            } else {
                match set_launch_at_login(desired) {
                    Ok(()) => *state.settings.borrow_mut() = None,
                    Err(err) => {
                        if let Some(settings) = state.settings.borrow_mut().as_mut() {
                            settings.error = Some(err);
                        }
                    }
                }
            }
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

fn launch_at_login_enabled() -> bool {
    unsafe { SMAppService::mainAppService().status() == SMAppServiceStatus::Enabled }
}

fn apply_launch_at_login(
    enabled: bool,
    mut status: impl FnMut() -> SMAppServiceStatus,
    register: impl FnOnce() -> Result<(), String>,
    unregister: impl FnOnce() -> Result<(), String>,
    open_settings: impl FnOnce(),
) -> Result<(), String> {
    let mut current = status();
    if enabled {
        let result = if matches!(
            current,
            SMAppServiceStatus::Enabled | SMAppServiceStatus::RequiresApproval
        ) {
            Ok(())
        } else {
            let res = register();
            current = status();
            res
        };
        match current {
            SMAppServiceStatus::Enabled => Ok(()),
            SMAppServiceStatus::RequiresApproval => {
                open_settings();
                Ok(())
            }
            _ => result,
        }
    } else {
        if current == SMAppServiceStatus::NotRegistered {
            return Ok(());
        }
        unregister().or_else(|err| {
            if status() == SMAppServiceStatus::NotRegistered {
                Ok(())
            } else {
                Err(err)
            }
        })
    }
}

fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    let service = unsafe { SMAppService::mainAppService() };
    apply_launch_at_login(
        enabled,
        || unsafe { service.status() },
        || {
            unsafe { service.registerAndReturnError() }
                .map_err(|err| err.localizedDescription().to_string())
        },
        || {
            unsafe { service.unregisterAndReturnError() }
                .map_err(|err| err.localizedDescription().to_string())
        },
        || unsafe { SMAppService::openSystemSettingsLoginItems() },
    )
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn symbol_icon(symbol: &NSString, label: &NSString, point_size: f64) -> Option<Retained<NSImage>> {
    let base = NSImage::imageWithSystemSymbolName_accessibilityDescription(symbol, Some(label))?;
    let config = unsafe {
        NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
            point_size,
            NSFontWeightRegular,
            NSImageSymbolScale::Medium,
        )
    };
    let icon = base.imageWithSymbolConfiguration(&config).unwrap_or(base);
    icon.setTemplate(true);
    Some(icon)
}

fn centered_refresh_draw_rect(icon_size: NSSize, dst_rect: NSRect) -> NSRect {
    let scale_x = dst_rect.size.width / ICON_BUTTON_SIZE;
    let scale_y = dst_rect.size.height / ICON_BUTTON_SIZE;
    // The 14pt `arrow.clockwise` ring sits 0.5pt left and 1.5pt below the symbol center.
    rect(
        dst_rect.origin.x + ((ICON_BUTTON_SIZE - icon_size.width) / 2.0 + 0.5) * scale_x,
        dst_rect.origin.y + ((ICON_BUTTON_SIZE - icon_size.height) / 2.0 + 1.5) * scale_y,
        icon_size.width * scale_x,
        icon_size.height * scale_y,
    )
}

fn centered_refresh_icon(icon: Retained<NSImage>) -> Retained<NSImage> {
    // A button-sized template keeps AppKit from rounding the symbol frame at scale changes.
    let size = icon.size();
    let draw = block2::RcBlock::new(move |dst_rect: NSRect| {
        icon.drawInRect(centered_refresh_draw_rect(size, dst_rect));
        objc2::runtime::Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(ICON_BUTTON_SIZE, ICON_BUTTON_SIZE),
        false,
        &draw,
    );
    image.setTemplate(true);
    image
}

fn make_scroll_view(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSScrollView> {
    let scroll_view = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
    scroll_view.setHasVerticalScroller(true);
    scroll_view.setHasHorizontalScroller(false);
    scroll_view.setAutohidesScrollers(true);
    scroll_view.setDrawsBackground(false);
    scroll_view.setBorderType(NSBorderType::NoBorder);
    scroll_view
}

fn make_label(
    mtm: MainThreadMarker,
    text: &str,
    font: &NSFont,
    color: &NSColor,
    alignment: NSTextAlignment,
) -> Retained<NSTextField> {
    let field = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    field.setFont(Some(font));
    field.setTextColor(Some(color));
    field.setAlignment(alignment);
    field.setSelectable(false);
    field
}

fn make_header_label(
    mtm: MainThreadMarker,
    title: &str,
    updated: Option<&str>,
    header_font: &NSFont,
    updated_font: &NSFont,
    primary: &NSColor,
    secondary: &NSColor,
) -> Retained<NSTextField> {
    let Some(updated) = updated else {
        return make_label(mtm, title, header_font, primary, NSTextAlignment::Left);
    };
    let field = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
    field.setAlignment(NSTextAlignment::Left);
    field.setSelectable(false);

    let kern = NSNumber::new_f64(4.0);
    let font_color_keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let gap_keys = unsafe { [NSFontAttributeName, NSKernAttributeName] };
    let title_attrs = NSDictionary::<NSAttributedStringKey, AnyObject>::from_slices(
        &font_color_keys,
        &[header_font, primary],
    );
    let gap_attrs = NSDictionary::<NSAttributedStringKey, AnyObject>::from_slices(
        &gap_keys,
        &[updated_font, &*kern],
    );
    let updated_attrs = NSDictionary::<NSAttributedStringKey, AnyObject>::from_slices(
        &font_color_keys,
        &[updated_font, secondary],
    );

    let attr = unsafe {
        let s = NSMutableAttributedString::initWithString_attributes(
            NSMutableAttributedString::alloc(),
            &NSString::from_str(title),
            Some(&title_attrs),
        );
        let gap = NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            ns_string!("\u{00A0}"),
            Some(&gap_attrs),
        );
        s.appendAttributedString(&gap);
        let nbsp = updated.replace(' ', "\u{00A0}");
        let suffix = NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(&nbsp),
            Some(&updated_attrs),
        );
        s.appendAttributedString(&suffix);
        s
    };
    field.setAttributedStringValue(&attr);
    field
}

fn measure_size(field: &NSTextField, max_w: f64) -> NSSize {
    let size = field.sizeThatFits(NSSize::new(max_w, 10_000.0));
    NSSize::new(size.width.ceil(), size.height.ceil())
}

fn layout_table(
    mtm: MainThreadMarker,
    document_view: &FlippedView,
    view: &UsageView,
    max_popover_w: f64,
    right_pad: f64,
) -> (f64, f64) {
    document_view.setSubviews(&NSArray::new());

    match view {
        UsageView::Empty(message) => {
            let popover_w = MIN_WIDTH.min(max_popover_w);
            let inner_w = (popover_w - PAD - right_pad).max(0.0);
            let font = NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular });
            let label = make_label(
                mtm,
                message,
                &font,
                &NSColor::secondaryLabelColor(),
                NSTextAlignment::Left,
            );
            let h = measure_size(&label, inner_w).height;
            label.setFrame(rect(0.0, 0.0, inner_w, h));
            document_view.addSubview(&label);
            (popover_w, h + 4.0)
        }
        UsageView::Sections(sections) => {
            let header_font =
                NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightSemibold });
            let label_font = NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular });
            let value_font =
                NSFont::monospacedDigitSystemFontOfSize_weight(12.0, unsafe { NSFontWeightMedium });
            let reset_font = NSFont::monospacedDigitSystemFontOfSize_weight(12.0, unsafe {
                NSFontWeightRegular
            });
            let primary = NSColor::labelColor();
            let secondary = NSColor::secondaryLabelColor();

            struct BuiltRow {
                label: Retained<NSTextField>,
                value: Retained<NSTextField>,
                reset: Option<Retained<NSTextField>>,
            }
            struct BuiltSection {
                header: Retained<NSTextField>,
                rows: Vec<BuiltRow>,
            }

            let mut max_label_w = 0.0_f64;
            let mut max_value_w = 0.0_f64;
            let mut max_reset_w = 0.0_f64;

            let built: Vec<BuiltSection> = sections
                .iter()
                .map(|section| {
                    let header = make_header_label(
                        mtm,
                        &section.title,
                        section.updated.as_deref(),
                        &header_font,
                        &reset_font,
                        &primary,
                        &secondary,
                    );
                    let rows = section
                        .rows
                        .iter()
                        .map(|row| {
                            let label = make_label(
                                mtm,
                                &row.label,
                                &label_font,
                                &primary,
                                NSTextAlignment::Left,
                            );
                            let value = make_label(
                                mtm,
                                &row.value,
                                &value_font,
                                &primary,
                                NSTextAlignment::Right,
                            );
                            max_label_w = max_label_w.max(measure_size(&label, 10_000.0).width);
                            max_value_w = max_value_w.max(measure_size(&value, 10_000.0).width);
                            let reset = row.reset.as_deref().map(|r| {
                                let field = make_label(
                                    mtm,
                                    r,
                                    &reset_font,
                                    &secondary,
                                    NSTextAlignment::Right,
                                );
                                max_reset_w = max_reset_w.max(measure_size(&field, 10_000.0).width);
                                field
                            });
                            BuiltRow {
                                label,
                                value,
                                reset,
                            }
                        })
                        .collect();
                    BuiltSection { header, rows }
                })
                .collect();

            let gap_count = if max_reset_w > 0.0 { 2.0 } else { 1.0 };
            let desired_inner_w = max_label_w + max_value_w + max_reset_w + gap_count * COL_GAP;
            let popover_w = (desired_inner_w + PAD + right_pad).clamp(MIN_WIDTH, max_popover_w);
            let inner_w = (popover_w - PAD - right_pad).max(0.0);
            let usable_w = (inner_w - gap_count * COL_GAP).max(0.0);
            let min_label = max_label_w.min(usable_w * 0.35);
            let right_budget = (usable_w - min_label).max(0.0);
            let raw_right = max_value_w + max_reset_w;
            let (value_col_w, reset_col_w) = if raw_right <= right_budget || raw_right <= 0.0 {
                (max_value_w, max_reset_w)
            } else {
                let scale = right_budget / raw_right;
                let vw = (max_value_w * scale).floor();
                let rw = if max_reset_w > 0.0 {
                    (right_budget - vw).max(0.0)
                } else {
                    0.0
                };
                (vw, rw)
            };
            let right_used = value_col_w
                + if reset_col_w > 0.0 {
                    COL_GAP + reset_col_w
                } else {
                    0.0
                };
            let label_col_w = (inner_w - COL_GAP - right_used).max(0.0);
            let reset_x = inner_w - reset_col_w;
            let value_x = if reset_col_w > 0.0 {
                reset_x - COL_GAP - value_col_w
            } else {
                inner_w - value_col_w
            };

            let mut y = 0.0_f64;
            for (sec_idx, section) in built.into_iter().enumerate() {
                if sec_idx > 0 {
                    y += SECTION_SEP_GAP;
                    let sep = NSBox::initWithFrame(NSBox::alloc(mtm), rect(0.0, y, inner_w, 1.0));
                    sep.setBoxType(NSBoxType::Separator);
                    document_view.addSubview(&sep);
                    y += 1.0 + SECTION_SEP_GAP;
                }

                let header_h = measure_size(&section.header, inner_w).height;
                section.header.setFrame(rect(0.0, y, inner_w, header_h));
                document_view.addSubview(&section.header);
                y += header_h + HEADER_ROW_GAP;

                for (row_idx, row) in section.rows.into_iter().enumerate() {
                    if row_idx > 0 {
                        y += ROW_GAP;
                    }
                    let label_h = measure_size(&row.label, label_col_w).height;
                    let value_h = measure_size(&row.value, value_col_w).height;
                    let reset_h = row
                        .reset
                        .as_ref()
                        .map_or(0.0, |r| measure_size(r, reset_col_w).height);
                    let row_h = label_h.max(value_h).max(reset_h);

                    row.label.setFrame(rect(0.0, y, label_col_w, label_h));
                    row.value.setFrame(rect(value_x, y, value_col_w, value_h));
                    document_view.addSubview(&row.label);
                    document_view.addSubview(&row.value);
                    if let Some(reset_field) = row.reset {
                        reset_field.setFrame(rect(reset_x, y, reset_col_w, reset_h));
                        document_view.addSubview(&reset_field);
                    }
                    y += row_h;
                }
            }

            (popover_w, y + 4.0)
        }
    }
}

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(App {
            status: OnceCell::new(),
            popover_ui: OnceCell::new(),
            client: RefCell::default(),
            usage: RefCell::default(),
            last_layout: RefCell::default(),
            last_error: RefCell::default(),
            connection: Cell::new(ConnectionUiState::default()),
            settings: RefCell::default(),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn make_popover(&self) -> PopoverUi {
        let mtm = self.mtm();
        let inner_w = MIN_WIDTH - 2.0 * PAD;

        let root = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, MIN_WIDTH, 160.0));
        // NSPopover owns root's frame origin; explicit subview frames handle resizing.
        root.setAutoresizesSubviews(false);

        let status_label = NSTextField::labelWithString(ns_string!(""), mtm);
        status_label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            12.0,
            unsafe { NSFontWeightRegular },
        )));
        status_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        status_label.setAlignment(NSTextAlignment::Right);
        status_label.setSelectable(false);
        root.addSubview(&status_label);

        let refresh_label = ns_string!("Refresh");
        let refresh_icon = symbol_icon(
            ns_string!("arrow.clockwise"),
            refresh_label,
            REFRESH_ICON_SIZE,
        )
        .map(centered_refresh_icon);
        let refresh_button = IconButton::new(mtm, refresh_label, refresh_icon.as_deref(), false);
        unsafe {
            refresh_button.setTarget(Some(self));
            refresh_button.setAction(Some(sel!(refreshClicked:)));
        }
        root.addSubview(&refresh_button);

        let settings_label = ns_string!("Settings");
        let settings_icon =
            symbol_icon(ns_string!("gearshape"), settings_label, SETTINGS_ICON_SIZE);
        let settings_button = IconButton::new(mtm, settings_label, settings_icon.as_deref(), false);
        unsafe {
            settings_button.setTarget(Some(self));
            settings_button.setAction(Some(sel!(settingsClicked:)));
        }
        root.addSubview(&settings_button);

        let quit_label = ns_string!("Quit");
        let quit_icon = symbol_icon(ns_string!("power"), quit_label, QUIT_ICON_SIZE);
        let quit_button = IconButton::new(mtm, quit_label, quit_icon.as_deref(), true);
        unsafe {
            quit_button.setTarget(None);
            quit_button.setAction(Some(sel!(terminate:)));
        }
        root.addSubview(&quit_button);

        let scroll_view = make_scroll_view(
            mtm,
            rect(PAD, PAD, MIN_WIDTH - PAD - SCROLL_RIGHT_PAD, 100.0),
        );
        let document_view = FlippedView::new(mtm, rect(0.0, 0.0, inner_w, 100.0));
        scroll_view.setDocumentView(Some(&document_view));
        root.addSubview(&scroll_view);

        let make_error_label = || {
            let label = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
            label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            label.setTextColor(Some(&NSColor::systemRedColor()));
            label.setSelectable(true);
            label
        };

        let error_scroll =
            make_scroll_view(mtm, rect(PAD, PAD, MIN_WIDTH - PAD - SCROLL_RIGHT_PAD, 0.0));
        error_scroll.setHidden(true);
        let error_label = make_error_label();
        error_scroll.setDocumentView(Some(&error_label));
        root.addSubview(&error_scroll);

        let settings_view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        settings_view.setHidden(true);
        let launch_at_login_checkbox = unsafe {
            NSButton::checkboxWithTitle_target_action(
                ns_string!("Launch at Login"),
                Some(self),
                Some(sel!(settingsCheckboxChanged:)),
                mtm,
            )
        };
        launch_at_login_checkbox.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, unsafe {
            NSFontWeightRegular
        })));
        settings_view.addSubview(&launch_at_login_checkbox);

        let settings_error_label = make_error_label();
        settings_error_label.setHidden(true);
        settings_view.addSubview(&settings_error_label);

        let settings_cancel_button = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Cancel"),
                Some(self),
                Some(sel!(settingsCancelClicked:)),
                mtm,
            )
        };
        settings_cancel_button.setControlSize(NSControlSize::Small);
        settings_cancel_button.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        settings_cancel_button.setKeyEquivalent(ns_string!("\u{1b}"));
        settings_view.addSubview(&settings_cancel_button);

        let settings_save_button = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Save"),
                Some(self),
                Some(sel!(settingsSaveClicked:)),
                mtm,
            )
        };
        settings_save_button.setControlSize(NSControlSize::Small);
        settings_save_button.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        settings_save_button.setKeyEquivalent(ns_string!("\r"));
        settings_view.addSubview(&settings_save_button);

        root.addSubview(&settings_view);

        let controller = NSViewController::new(mtm);
        controller.setView(&root);

        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        popover.setContentViewController(Some(&controller));
        popover.setContentSize(NSSize::new(MIN_WIDTH, 160.0));

        PopoverUi {
            popover,
            scroll_view,
            document_view,
            error_scroll,
            error_label,
            settings_view,
            launch_at_login_checkbox,
            settings_error_label,
            settings_cancel_button,
            settings_save_button,
            status_label,
            refresh_button,
            settings_button,
            quit_button,
        }
    }

    fn apply_update(&self, update: UiUpdate) {
        let state = self.ivars();
        let mut conn = state.connection.get();
        let authoritative = conn.apply_update(&update);
        state.connection.set(conn);
        *state.usage.borrow_mut() = update.state;
        if authoritative || update.error.is_none() {
            *state.last_error.borrow_mut() = update.error;
        }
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
        self.render_at(Timestamp::now(), self.max_popover_size());
    }

    fn render_at(&self, now: Timestamp, max_size: NSSize) {
        let Some(ui) = self.ivars().popover_ui.get() else {
            return;
        };
        let mtm = self.mtm();
        let state = self.ivars();
        let max_h = max_size.height;
        let header_h = TOP_PAD + ICON_BUTTON_SIZE + TOP_GAP;

        let conn = state.connection.get();
        let status_text = NSString::from_str(conn.status.label());
        if ui.status_label.stringValue() != status_text {
            ui.status_label.setStringValue(&status_text);
        }
        ui.refresh_button
            .set_refreshing(state.client.borrow().is_some(), conn.refreshing);
        let open_settings = state
            .settings
            .borrow()
            .as_ref()
            .map(|settings| settings.error.clone());
        let showing_settings = open_settings.is_some();
        ui.settings_button.set_active(
            showing_settings,
            if showing_settings {
                ns_string!("Close Settings")
            } else {
                ns_string!("Settings")
            },
        );

        let layout_header = |popover_w: f64, total_h: f64| {
            let quit_x = popover_w - RIGHT_PAD - ICON_BUTTON_SIZE;
            let settings_x = quit_x - ICON_BUTTON_GAP - ICON_BUTTON_SIZE;
            let refresh_x = settings_x - ICON_BUTTON_GAP - ICON_BUTTON_SIZE;
            let btn_y = total_h - TOP_PAD - ICON_BUTTON_SIZE;
            let status_w = (refresh_x - STATUS_BUTTON_GAP - PAD).max(0.0);
            let status_h = measure_size(&ui.status_label, status_w)
                .height
                .min(ICON_BUTTON_SIZE);
            let status_y = btn_y + (ICON_BUTTON_SIZE - status_h) / 2.0;

            ui.status_label
                .setFrame(rect(PAD, status_y, status_w, status_h));
            ui.refresh_button
                .setFrame(rect(refresh_x, btn_y, ICON_BUTTON_SIZE, ICON_BUTTON_SIZE));
            ui.settings_button.setFrame(rect(
                settings_x,
                btn_y,
                ICON_BUTTON_SIZE,
                ICON_BUTTON_SIZE,
            ));
            ui.quit_button
                .setFrame(rect(quit_x, btn_y, ICON_BUTTON_SIZE, ICON_BUTTON_SIZE));
        };

        if let Some(settings_err) = open_settings {
            ui.scroll_view.setHidden(true);
            ui.error_scroll.setHidden(true);
            ui.settings_view.setHidden(false);

            let popover_w = state
                .last_layout
                .borrow()
                .as_ref()
                .map_or(MIN_WIDTH, |cached| cached.popover_width)
                .max(MIN_WIDTH)
                .min(max_size.width);
            let inner_w = (popover_w - 2.0 * PAD).max(0.0);
            let save_size = ui
                .settings_save_button
                .sizeThatFits(NSSize::new(inner_w, 100.0));
            let cancel_size = ui
                .settings_cancel_button
                .sizeThatFits(NSSize::new(inner_w, 100.0));
            let btn_h = save_size.height.max(cancel_size.height).ceil();
            let save_w = save_size.width.ceil().max(DIALOG_BUTTON_MIN_WIDTH);
            let cancel_w = cancel_size.width.ceil().max(DIALOG_BUTTON_MIN_WIDTH);
            let save_x = popover_w - PAD - save_w;
            let cancel_x = save_x - SETTINGS_SPACING - cancel_w;

            let checkbox_size = ui
                .launch_at_login_checkbox
                .sizeThatFits(NSSize::new(inner_w, 100.0));
            let checkbox_w = checkbox_size.width.ceil().min(inner_w);
            let checkbox_h = checkbox_size.height.ceil();

            let mut y = PAD + btn_h;
            if let Some(err) = &settings_err {
                let err_str = NSString::from_str(err);
                if ui.settings_error_label.stringValue() != err_str {
                    ui.settings_error_label.setStringValue(&err_str);
                }
                ui.settings_error_label.setHidden(false);
                let max_err_h =
                    (max_h - header_h - y - 2.0 * SETTINGS_SPACING - checkbox_h - GAP).max(0.0);
                let err_h = measure_size(&ui.settings_error_label, inner_w)
                    .height
                    .min(max_err_h);
                y += SETTINGS_SPACING;
                ui.settings_error_label
                    .setFrame(rect(PAD, y, inner_w, err_h));
                y += err_h + SETTINGS_SPACING;
            } else {
                ui.settings_error_label.setHidden(true);
                y += PAD;
            }

            ui.launch_at_login_checkbox
                .setFrame(rect(PAD, y, checkbox_w, checkbox_h));
            let body_h = y + checkbox_h + GAP;
            let total_h = (header_h + body_h).clamp(MIN_HEIGHT, max_h);

            layout_header(popover_w, total_h);
            ui.settings_view
                .setFrame(rect(0.0, 0.0, popover_w, (total_h - header_h).max(0.0)));
            ui.settings_cancel_button
                .setFrame(rect(cancel_x, PAD, cancel_w, btn_h));
            ui.settings_save_button
                .setFrame(rect(save_x, PAD, save_w, btn_h));
            ui.popover.setContentSize(NSSize::new(popover_w, total_h));
            return;
        }

        ui.settings_view.setHidden(true);
        ui.scroll_view.setHidden(false);

        let max_error_h = (max_h - header_h - MIN_CONTENT_HEIGHT - PAD - GAP).clamp(0.0, 120.0);

        let is_legacy = ui.scroll_view.scrollerStyle() == NSScrollerStyle::Legacy;
        let legacy_w = if is_legacy {
            NSScroller::scrollerWidthForControlSize_scrollerStyle(
                NSControlSize::Regular,
                NSScrollerStyle::Legacy,
                mtm,
            )
        } else {
            0.0
        };
        let legacy_right_pad = (SCROLL_RIGHT_PAD + legacy_w + LEGACY_SCROLLER_GAP).max(PAD);

        let error_text = state.last_error.borrow().clone();
        let mut error_changed = false;
        if let Some(err) = &error_text {
            let err_str = NSString::from_str(err);
            if ui.error_label.stringValue() != err_str {
                ui.error_label.setStringValue(&err_str);
                error_changed = true;
            }
            ui.error_scroll.setHidden(false);
        } else {
            if !ui.error_label.stringValue().isEqualToString(ns_string!("")) {
                ui.error_label.setStringValue(ns_string!(""));
            }
            ui.error_scroll.setHidden(true);
        }

        let measure_error = |popover_w: f64| -> (f64, f64, f64) {
            if error_text.is_none() {
                return (0.0, 0.0, 0.0);
            }
            let base_w = (popover_w - 2.0 * PAD).max(0.0);
            let full_h = measure_size(&ui.error_label, base_w).height;
            if is_legacy && full_h > max_error_h {
                let err_doc_w = (popover_w - PAD - legacy_right_pad).max(0.0);
                let wrapped_h = measure_size(&ui.error_label, err_doc_w).height;
                (err_doc_w, wrapped_h, wrapped_h.min(max_error_h))
            } else {
                (base_w, full_h, full_h.min(max_error_h))
            }
        };

        let vertical_layout = |content_h: f64, error_box_h: f64| -> (f64, f64, f64) {
            let scroll_bottom = if error_text.is_some() {
                PAD + error_box_h + GAP
            } else {
                PAD
            };
            let desired_h = scroll_bottom + content_h.max(MIN_CONTENT_HEIGHT) + header_h;
            let total_h = desired_h.clamp(MIN_HEIGHT, max_h);
            let scroll_h = (total_h - scroll_bottom - header_h).max(MIN_CONTENT_HEIGHT);
            (scroll_bottom, total_h, scroll_h)
        };

        let view = state.usage.borrow().view(now);
        let cached_hit = state.last_layout.borrow().as_ref().and_then(|cached| {
            if cached.view == view
                && (cached.max_width - max_size.width).abs() <= 0.5
                && (cached.max_height - max_h).abs() <= 0.5
                && cached.error_text == error_text
                && (cached.legacy_scroller_w - legacy_w).abs() <= 0.5
            {
                Some((
                    cached.popover_width,
                    cached.content_height,
                    cached.right_pad,
                ))
            } else {
                None
            }
        });

        let (prev_scroll, popover_w, content_h, right_pad) = if let Some((pw, ch, rp)) = cached_hit
        {
            (None, pw, ch, rp)
        } else {
            let prev = ui.document_view.visibleRect().origin;
            let (mut pw, mut ch) = layout_table(mtm, &ui.document_view, &view, max_size.width, PAD);
            let mut rp = PAD;
            let (_, _, err_box_h) = measure_error(pw);
            if is_legacy && ch > vertical_layout(ch, err_box_h).2 {
                (pw, ch) = layout_table(
                    mtm,
                    &ui.document_view,
                    &view,
                    max_size.width,
                    legacy_right_pad,
                );
                rp = legacy_right_pad;
            }
            *state.last_layout.borrow_mut() = Some(CachedLayout {
                view,
                max_width: max_size.width,
                max_height: max_h,
                error_text: error_text.clone(),
                legacy_scroller_w: legacy_w,
                right_pad: rp,
                popover_width: pw,
                content_height: ch,
            });
            (Some(prev), pw, ch, rp)
        };

        let (err_doc_w, err_full_h, error_box_h) = measure_error(popover_w);
        let (scroll_bottom, total_h, scroll_h) = vertical_layout(content_h, error_box_h);
        let scroll_w = (popover_w - PAD - SCROLL_RIGHT_PAD).max(0.0);
        let doc_w = (popover_w - PAD - right_pad).max(0.0);

        layout_header(popover_w, total_h);
        if error_text.is_some() {
            ui.error_scroll
                .setFrame(rect(PAD, PAD, scroll_w, error_box_h));
            ui.error_label
                .setFrame(rect(0.0, 0.0, err_doc_w, err_full_h.max(error_box_h)));
            if error_changed {
                ui.error_label.scrollPoint(NSPoint::ZERO);
            }
        }
        ui.scroll_view
            .setFrame(rect(PAD, scroll_bottom, scroll_w, scroll_h));
        ui.document_view
            .setFrame(rect(0.0, 0.0, doc_w, content_h.max(scroll_h)));
        if let Some(origin) = prev_scroll {
            ui.document_view.scrollPoint(origin);
        }
        ui.popover.setContentSize(NSSize::new(popover_w, total_h));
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

#[cfg(feature = "screenshot")]
pub const SCREENSHOT_SCALE: f64 = 2.0;

#[cfg(feature = "screenshot")]
pub struct CapturedPng {
    pub width: f64,
    pub height: f64,
    pub base64: String,
}

#[cfg(feature = "screenshot")]
pub struct DemoScreenshots {
    pub popover: CapturedPng,
    pub menubar: CapturedPng,
}

#[cfg(feature = "screenshot")]
fn capture_view_png(
    mtm: MainThreadMarker,
    dark: &NSAppearance,
    view: &NSView,
    size: NSSize,
) -> Result<CapturedPng, String> {
    let host_window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, size.width, size.height),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    host_window.setAppearance(Some(dark));
    host_window.setOpaque(false);
    host_window.setBackgroundColor(Some(&NSColor::clearColor()));
    view.setAppearance(Some(dark));
    view.setFrame(rect(0.0, 0.0, size.width, size.height));
    host_window.setContentView(Some(view));
    view.layoutSubtreeIfNeeded();

    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            (size.width * SCREENSHOT_SCALE).round() as isize,
            (size.height * SCREENSHOT_SCALE).round() as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }
    .ok_or_else(|| "Could not allocate screenshot bitmap.".to_owned())?;
    rep.setSize(size);
    view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &rep);
    host_window.setContentView(None);

    let props = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }
        .ok_or_else(|| "Could not encode screenshot PNG.".to_owned())?;
    Ok(CapturedPng {
        width: rep.pixelsWide() as f64,
        height: rep.pixelsHigh() as f64,
        base64: png
            .base64EncodedStringWithOptions(NSDataBase64EncodingOptions::empty())
            .to_string(),
    })
}

#[cfg(feature = "screenshot")]
pub fn render_demo_screenshots(icon_path: &std::path::Path) -> Result<DemoScreenshots, String> {
    use usage::ServerConfigStreamEvent;

    let mtm = MainThreadMarker::new().expect("AppKit runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let dark = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) }
        .ok_or_else(|| "Dark Aqua appearance is unavailable.".to_owned())?;
    app.setAppearance(Some(&dark));

    let delegate = Delegate::new(mtm);
    let state = delegate.ivars();
    let _ = state.popover_ui.get_or_init(|| delegate.make_popover());

    let snapshot: ServerConfigStreamEvent = serde_json::from_str(
        r#"{
          "version": 1,
          "type": "snapshot",
          "config": {
            "providers": [
              {
                "instanceId": "codex",
                "driver": "codex",
                "displayName": "Codex",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-08T06:42:00Z",
                  "windows": [
                    {
                      "id": "primary",
                      "kind": "weekly",
                      "label": "Weekly",
                      "usedPercent": 100,
                      "resetsAt": "2026-12-10T13:44:00Z"
                    }
                  ],
                  "resetCredits": { "availableCount": 2 }
                }
              },
              {
                "instanceId": "antigravity",
                "driver": "antigravity",
                "displayName": "Antigravity",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-08T06:41:00Z",
                  "windows": [
                    {
                      "id": "cg-5h",
                      "kind": "session",
                      "label": "Claude and GPT models · 5-hour",
                      "usedPercent": 2,
                      "resetsAt": "2026-12-08T09:43:00Z"
                    },
                    {
                      "id": "gem-5h",
                      "kind": "session",
                      "label": "Gemini models · 5-hour",
                      "usedPercent": 3,
                      "resetsAt": "2026-12-08T11:14:00Z"
                    },
                    {
                      "id": "cg-weekly",
                      "kind": "weekly",
                      "label": "Claude and GPT models · weekly",
                      "usedPercent": 1,
                      "resetsAt": "2026-12-15T03:44:00Z"
                    },
                    {
                      "id": "gem-weekly",
                      "kind": "weekly",
                      "label": "Gemini models · weekly",
                      "usedPercent": 11,
                      "resetsAt": "2026-12-13T22:44:00Z"
                    }
                  ]
                }
              },
              {
                "instanceId": "claudeAgent",
                "driver": "claudeAgent",
                "displayName": "Claude",
                "enabled": true,
                "installed": true,
                "status": "ready",
                "usageLimits": {
                  "checkedAt": "2026-12-08T06:42:00Z",
                  "windows": [
                    {
                      "id": "five_hour",
                      "kind": "session",
                      "label": "Session",
                      "usedPercent": 3,
                      "resetsAt": "2026-12-08T10:59:00Z"
                    },
                    {
                      "id": "seven_day",
                      "kind": "weekly",
                      "label": "Weekly",
                      "usedPercent": 70,
                      "resetsAt": "2026-12-08T22:59:00Z"
                    }
                  ]
                }
              }
            ]
          }
        }"#,
    )
    .map_err(|err| format!("Invalid demo snapshot JSON: {err}"))?;

    state.usage.borrow_mut().apply_event(snapshot);
    state
        .connection
        .set(ConnectionUiState::with_status(ConnectionStatus::Connected));

    let now: Timestamp = "2026-12-08T06:44:00Z"
        .parse()
        .map_err(|err| format!("Invalid demo timestamp: {err}"))?;
    let ui = state
        .popover_ui
        .get()
        .ok_or_else(|| "Popover UI was not initialized.".to_owned())?;
    ui.scroll_view.setScrollerStyle(NSScrollerStyle::Overlay);
    delegate.render_at(now, NSSize::new(MAX_WIDTH, 700.0));

    let size = ui.popover.contentSize();
    let root = ui
        .popover
        .contentViewController()
        .ok_or_else(|| "Popover has no content view controller.".to_owned())?
        .view();
    ui.popover.setContentViewController(None);

    // Enable the refresh button so it renders with active (non-dimmed) styling.
    ui.refresh_button.set_refreshing(true, false);

    let popover = capture_view_png(mtm, &dark, &root, size)?;

    // Render matching macOS menu bar items (active pill + AppIcon + status symbols + clock).
    let bar_w = (size.width + 2.0 * 92.0).ceil();
    let bar_h = 28.0_f64;
    let bar = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, bar_w, bar_h));

    let pill_w = 32.0;
    let pill_h = 22.0;
    let pill = NSBox::initWithFrame(
        NSBox::alloc(mtm),
        rect(
            (bar_w - pill_w) / 2.0,
            (bar_h - pill_h) / 2.0,
            pill_w,
            pill_h,
        ),
    );
    pill.setBoxType(NSBoxType::Custom);
    pill.setBorderWidth(0.0);
    pill.setCornerRadius(5.5);
    pill.setFillColor(&NSColor::colorWithWhite_alpha(1.0, 0.15));
    bar.addSubview(&pill);

    let icon_str = icon_path
        .to_str()
        .ok_or_else(|| format!("App icon path is not valid UTF-8: {}", icon_path.display()))?;
    let app_icon = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(icon_str))
        .ok_or_else(|| format!("Could not load app icon from {}.", icon_path.display()))?;
    app_icon.setSize(NSSize::new(18.0, 18.0));
    let icon_btn = NSButton::initWithFrame(
        NSButton::alloc(mtm),
        rect((bar_w - 18.0) / 2.0, (bar_h - 18.0) / 2.0, 18.0, 18.0),
    );
    icon_btn.setTitle(ns_string!(""));
    icon_btn.setBordered(false);
    icon_btn.setImagePosition(NSCellImagePosition::ImageOnly);
    icon_btn.setImage(Some(&app_icon));
    bar.addSubview(&icon_btn);

    let clock = NSTextField::labelWithString(ns_string!("Tue 9:41"), mtm);
    clock.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, unsafe {
        NSFontWeightMedium
    })));
    clock.setTextColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.80)));
    let clock_s = measure_size(&clock, 120.0);
    let clock_x = bar_w - 18.0 - clock_s.width;
    clock.setFrame(rect(
        clock_x,
        (bar_h - clock_s.height) / 2.0 - 0.5,
        clock_s.width,
        clock_s.height,
    ));
    bar.addSubview(&clock);

    let mut cursor_x = clock_x - 10.0;
    let status_tint = NSColor::colorWithWhite_alpha(1.0, 0.72);
    for (sym, pts) in [
        (ns_string!("switch.2"), 12.0),
        (ns_string!("wifi"), 12.5),
        (ns_string!("battery.75percent"), 14.0),
    ] {
        if let Some(base) = NSImage::imageWithSystemSymbolName_accessibilityDescription(sym, None) {
            let config = unsafe {
                NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
                    pts,
                    NSFontWeightMedium,
                    NSImageSymbolScale::Medium,
                )
            };
            let img = base.imageWithSymbolConfiguration(&config).unwrap_or(base);
            img.setTemplate(true);
            let s = img.size();
            cursor_x -= s.width;
            let btn = NSButton::initWithFrame(
                NSButton::alloc(mtm),
                rect(cursor_x, (bar_h - s.height) / 2.0, s.width, s.height),
            );
            btn.setTitle(ns_string!(""));
            btn.setBordered(false);
            btn.setImagePosition(NSCellImagePosition::ImageOnly);
            btn.setImage(Some(&img));
            btn.setContentTintColor(Some(&status_tint));
            bar.addSubview(&btn);
            cursor_x -= 10.0;
        }
    }

    let menubar = capture_view_png(mtm, &dark, &bar, NSSize::new(bar_w, bar_h))?;
    Ok(DemoScreenshots { popover, menubar })
}

#[cfg(test)]
#[path = "../tests/unit/lib.rs"]
mod tests;
