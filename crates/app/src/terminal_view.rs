//! Draws one session's screen and sends it keys and mouse events.
//!
//! It only ever reads the latest published screen, so it never waits for the session.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::{
    Appearance, Cursor, CursorShape, MouseEvents, Place, Rgb, Run, Screen, Scroll, SelectionKind,
    Session, Size as GridSize, Status, Style, Underline, WebLink,
};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Font, FontFeatures, FontStyle, FontWeight,
    Hitbox, HitboxBehavior, Hsla, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent,
    LineLayout, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, NoAction, ParentElement as _, PathBuilder, Pixels, Point, Render, ScrollDelta,
    ScrollEvent, SharedString, Styled as _, Task, TextRun, UTF16Selection, UnderlineStyle, Window,
    black, canvas, div, fill, font, outline, point, px, rgb, size,
};

use gpui_kit::component::ActiveTheme as _;
use settings::{Bell, Mark, SessionSettings, Settings};

use crate::boxes::{self, Shape};
use crate::keys::{self, KeyOptions, MouseAction};
use crate::mark;
use crate::paste::{self, Clipboard};
use crate::preferences::{self, Preferences};
use crate::scrollbar::Scrollbar;
use crate::theme;

/// For key bindings.
const CONTEXT: &str = "Terminal";
const SIDE_PADDING: Pixels = px(8.);
const TOP_PADDING: Pixels = px(6.);
/// Always kept free, so that the text doesn't move when the scroll bar appears. It is the padding
/// on the right too.
const SCROLLBAR_WIDTH: Pixels = px(12.);
/// Lines that the systems report for one notch of the wheel, unless the user changed it.
const LINES_PER_NOTCH: usize = 3;
/// How often a selection that is dragged past the edge scrolls.
const SELECTION_SCROLL: Duration = Duration::from_millis(50);

/// How long the screen is lit up for the bell.
const FLASH: Duration = Duration::from_millis(120);
/// The shortest time between two rings. A file that isn't text can ring hundreds of times, and
/// quick flashes are bad for some people.
const BELL_PAUSE: Duration = Duration::from_millis(500);

/// Every key in the terminal is for the device, so the shortcuts that GPUI Kit sets up for the
/// whole window are turned off there.
pub fn init(cx: &mut App) {
    let kit_shortcuts = [
        "tab",
        "shift-tab",
        "ctrl-c",
        "cmd-c",
        "shift-f10",
        "ctrl-shift-i",
        "cmd-alt-i",
    ];
    cx.bind_keys(kit_shortcuts.map(|keys| KeyBinding::new(keys, NoAction, Some(CONTEXT))));
}

/// The user wants to paste this.
pub struct PasteRequested(pub String);

impl EventEmitter<PasteRequested> for TerminalView {}

pub struct TerminalView {
    session: Session,
    focus: FocusHandle,
    /// What its saved session and folders set.
    own: SessionSettings,
    /// The user's settings, with its own in their place.
    settings: Settings,
    look: Look,
    /// Steps that the text is larger than in the settings.
    zoom: i32,
    /// The room it had when it was last drawn.
    area: Option<gpui::Size<Pixels>>,
    /// The size last asked for. The screen follows a moment later.
    grid: GridSize,
    /// Text that an input method is still composing.
    composing: Option<String>,
    /// The cell and button of the last mouse event, so that a move within a cell isn't repeated.
    mouse: Option<((u16, u16), Option<MouseButton>)>,
    /// Part of a line that the wheel has moved so far.
    wheel: f32,
    /// While the scroll bar's handle is dragged: how far below its top it was grabbed.
    dragging_handle: Option<Pixels>,
    /// While text is being selected with the mouse.
    selecting: Option<Selecting>,
    /// The cell that the mouse is over.
    pointed: Option<(u16, u16)>,
    /// The key that opens links is held.
    opens_links: bool,
    /// The link that the button went down on. It opens once the button comes up there.
    pressed_link: Option<Arc<str>>,
    /// The device was told that this is a VT terminal.
    vt_keys: bool,
    /// How often the bell has rung, as far as we have noticed.
    bells: u64,
    rang_at: Option<Instant>,
    /// Runs while the screen is lit up.
    flash: Option<Task<()>>,
}

struct Selecting {
    mouse: Point<Pixels>,
    layout: Layout,
    /// Runs while the mouse is above or below the terminal.
    scroll: Option<Task<()>>,
}

/// How text is drawn.
#[derive(Clone, PartialEq)]
struct Look {
    font: Font,
    size: Pixels,
    /// As a multiple of the size.
    line_height: f32,
    appearance: Appearance,
}

impl Look {
    fn new(zoom: i32, settings: &Settings, cx: &App) -> Self {
        let terminal = &settings.terminal;
        let size = (terminal.font_size + zoom as f32).clamp(
            settings::Terminal::SMALLEST_FONT,
            settings::Terminal::LARGEST_FONT,
        );
        Self {
            font: Font {
                // A ligature would draw several cells as one.
                features: FontFeatures(Arc::new(
                    ["calt", "liga", "clig"].map(|tag| (tag.into(), 0)).into(),
                )),
                ..font(cx.global::<Preferences>().drawn_font(&terminal.font))
            },
            size: px(size),
            line_height: terminal.line_height,
            appearance: theme::appearance(terminal),
        }
    }
}

/// Where the cells are. Cells are a whole number of device pixels, so they line up exactly.
#[derive(Clone, Copy)]
struct Layout {
    origin: Point<Pixels>,
    cell: gpui::Size<Pixels>,
    /// From the top of a cell.
    baseline: Pixels,
    grid: GridSize,
    /// The strip along the right edge.
    scrollbar: Bounds<Pixels>,
}

impl Layout {
    fn new(look: &Look, bounds: Bounds<Pixels>, window: &Window) -> Self {
        let zero = shape("0", &look.font, look.size, window);
        let scale = window.scale_factor();
        let whole = |length: Pixels| px((f32::from(length) * scale).round().max(1.) / scale);
        let cell = size(whole(zero.width), whole(look.size * look.line_height));
        let cells = |length: Pixels, cell: Pixels| (length / cell).max(0.) as u16;
        // The font's own height, in the middle of the line.
        let above = (cell.height - zero.ascent - zero.descent) / 2.;
        let scrollbar = Bounds::from_corners(
            point(bounds.right() - SCROLLBAR_WIDTH, bounds.top()),
            bounds.bottom_right(),
        );
        Self {
            origin: window.pixel_snap_point(bounds.origin + point(SIDE_PADDING, TOP_PADDING)),
            cell,
            baseline: whole((above + zero.ascent).max(px(0.))),
            grid: GridSize {
                columns: cells(
                    bounds.size.width - SIDE_PADDING - SCROLLBAR_WIDTH,
                    cell.width,
                ),
                rows: cells(bounds.size.height - TOP_PADDING * 2., cell.height),
            },
            scrollbar,
        }
    }

    fn position(&self, column: u16, row: u16) -> Point<Pixels> {
        self.origin
            + point(
                self.cell.width * f32::from(column),
                self.cell.height * f32::from(row),
            )
    }

    fn cells(&self, column: u16, row: u16, columns: u16) -> Bounds<Pixels> {
        let area = size(self.cell.width * f32::from(columns), self.cell.height);
        Bounds::new(self.position(column, row), area)
    }

    fn scrollbar(&self, screen: &Screen) -> Option<Scrollbar> {
        let height = self.scrollbar.size.height.into();
        Scrollbar::new(height, screen.size.rows.into(), screen.history_lines)
    }

    /// The cell at a position, or `None` if there is none.
    fn cell_under(&self, position: Point<Pixels>) -> Option<(u16, u16)> {
        let GridSize { columns, rows } = self.grid;
        let all = self.cells(0, 0, columns).size.width;
        let area = size(all, self.cell.height * f32::from(rows));
        (Bounds::new(self.origin, area).contains(&position)).then(|| self.cell_at(position))
    }

    /// The nearest cell, also for a position outside the grid.
    fn cell_at(&self, position: Point<Pixels>) -> (u16, u16) {
        let offset = position - self.origin;
        let nearest = |offset: f32, count: u16| (offset.max(0.) as u16).min(count.max(1) - 1);
        (
            nearest(offset.x / self.cell.width, self.grid.columns),
            nearest(offset.y / self.cell.height, self.grid.rows),
        )
    }
}

impl Layout {
    /// The place nearest to a position, for selecting.
    fn place_at(&self, position: Point<Pixels>, screen: &Screen) -> Place {
        let (column, row) = self.cell_at(position);
        let across = position.x - self.position(column, row).x;
        Place {
            line: screen.line_at(row),
            column,
            right_half: across >= self.cell.width / 2.,
        }
    }

    /// How many lines to scroll for a mouse outside the rows: more the further away it is, and
    /// positive above them.
    fn lines_outside(&self, position: Point<Pixels>) -> i32 {
        let top = self.origin.y;
        let bottom = top + self.cell.height * f32::from(self.grid.rows);
        let lines = if position.y < top {
            ((top - position.y) / self.cell.height).ceil()
        } else if position.y > bottom {
            -((position.y - bottom) / self.cell.height).ceil()
        } else {
            0.
        };
        lines.clamp(-10., 10.) as i32
    }
}

/// The terminal size that fits an area, so a program starts with the right one.
pub fn grid_size(
    area: gpui::Size<Pixels>,
    settings: &Settings,
    window: &Window,
    cx: &App,
) -> GridSize {
    let bounds = Bounds::new(Point::default(), area);
    Layout::new(&Look::new(0, settings, cx), bounds, window).grid
}

fn shape(text: &str, font: &Font, size: Pixels, window: &Window) -> Arc<LineLayout> {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    // The text system keeps the layouts of the last frame, so unchanged text is only looked up.
    window
        .text_system()
        .layout_line(SharedString::new(text), size, &[run], None)
}

fn color(Rgb { r, g, b }: Rgb) -> Hsla {
    rgb(u32::from_be_bytes([0, r, g, b])).into()
}

impl TerminalView {
    pub fn new(
        session: Session,
        own: SessionSettings,
        grid: GridSize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut changes = session.changes();
        cx.spawn_in(window, async move |this, cx| {
            while changes.changed().await {
                let changed = this.update_in(cx, |this, window, cx| {
                    this.ring(window, cx);
                    cx.notify();
                });
                if changed.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if this.session.screen().modes.focus_events {
                let event = if window.is_window_active() {
                    "\x1b[I"
                } else {
                    "\x1b[O"
                };
                this.send(event);
            }
            cx.notify();
        })
        .detach();
        cx.observe_global::<Preferences>(|this, cx| this.update_settings(cx))
            .detach();
        let settings = cx.global::<Preferences>().for_session(&own);
        preferences::check_font(&settings.terminal.font, cx);
        let look = Look::new(0, &settings, cx);
        session.set_appearance(look.appearance);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let this = Self {
            session,
            focus,
            own,
            settings,
            look,
            zoom: 0,
            area: None,
            grid,
            composing: None,
            mouse: None,
            wheel: 0.,
            dragging_handle: None,
            selecting: None,
            pointed: None,
            opens_links: false,
            pressed_link: None,
            vt_keys: false,
            bells: 0,
            rang_at: None,
            flash: None,
        };
        this.update_session(cx);
        this
    }

    #[cfg(test)]
    pub fn grid(&self) -> GridSize {
        self.grid
    }

    /// The room it has, once it was drawn.
    pub fn area(&self) -> Option<gpui::Size<Pixels>> {
        self.area
    }

    /// The user's settings as they are for this terminal.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Whether keys go to the device. An input method needs every key while it is in the middle of
    /// a word.
    pub fn takes_keys(&self, window: &Window) -> bool {
        self.focus.is_focused(window) && self.composing.is_none()
    }

    /// The color that the session is marked with.
    pub fn mark(&self) -> Option<Mark> {
        mark::shown(self.own.mark)
    }

    /// Its saved session or a folder around it may have changed.
    pub fn use_own(&mut self, own: SessionSettings, cx: &mut Context<Self>) {
        if own != self.own {
            self.own = own;
            self.update_settings(cx);
        }
    }

    fn update_settings(&mut self, cx: &mut Context<Self>) {
        self.settings = cx.global::<Preferences>().for_session(&self.own);
        preferences::check_font(&self.settings.terminal.font, cx);
        self.update_look(cx);
        self.update_session(cx);
    }

    /// Makes the text larger or smaller by this many steps, or resets it.
    pub fn zoom(&mut self, steps: Option<i32>, cx: &mut Context<Self>) {
        let size = |zoom| Look::new(zoom, &self.settings, cx).size;
        let zoom = steps.map_or(0, |steps| self.zoom + steps);
        // At the smallest and largest size, more steps would have to be taken back one by one.
        if steps.is_none() || size(zoom) != size(self.zoom) {
            self.zoom = zoom;
            self.update_look(cx);
        }
    }

    fn update_look(&mut self, cx: &mut Context<Self>) {
        let look = Look::new(self.zoom, &self.settings, cx);
        if look == self.look {
            return;
        }
        if look.appearance != self.look.appearance {
            self.session.set_appearance(look.appearance);
        }
        self.look = look;
        cx.notify();
    }

    /// Passes on the settings that the session itself needs.
    fn update_session(&self, cx: &App) {
        let highlights = cx.global::<Preferences>().highlights();
        self.session.set_highlights(highlights.clone());
        let terminal = &self.settings.terminal;
        self.session.set_answerback(terminal.answerback.as_str());
        self.session.set_scroll_on_output(terminal.scroll_on_output);
    }

    /// Whether the keys send what the keys of a VT terminal sent.
    pub fn use_vt_keys(&mut self, vt: bool) {
        self.vt_keys = vt;
    }

    /// Flashes or sounds if the bell has rung.
    fn ring(&mut self, window: &Window, cx: &mut Context<Self>) {
        let bells = self.session.bells();
        if std::mem::replace(&mut self.bells, bells) == bells
            || self.rang_at.is_some_and(|at| at.elapsed() < BELL_PAUSE)
        {
            return;
        }
        self.rang_at = Some(Instant::now());
        match self.settings.terminal.bell {
            Bell::Off => {}
            Bell::Sound => window.play_system_bell(),
            Bell::Flash => {
                self.flash = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(FLASH).await;
                    // This fails when the tab has closed.
                    let _ = this.update(cx, |this, cx| {
                        this.flash = None;
                        cx.notify();
                    });
                }));
            }
        }
    }

    #[cfg(test)]
    pub fn is_flashing(&self) -> bool {
        self.flash.is_some()
    }

    #[cfg(test)]
    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub fn has_keyboard(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    fn send(&self, bytes: impl Into<Vec<u8>>) {
        // A closed session ignores keys. The window already says that it closed.
        let _ = self.session.send(bytes);
    }

    /// Sends something the user typed, and goes back to the newest line to show the result.
    fn send_typed(&self, bytes: impl Into<Vec<u8>>) {
        // The engine would keep it for the shell. A password typed too early must not end up there.
        if *self.session.status() == Status::Connecting {
            return;
        }
        self.show_newest();
        self.send(bytes);
    }

    /// Goes back to the newest line, with nothing selected, because something is being typed.
    pub fn show_newest(&self) {
        let screen = self.session.screen();
        if screen.scroll_offset > 0 {
            self.session.scroll(Scroll::Bottom);
        }
        if !screen.selection.is_empty() {
            self.session.clear_selection();
        }
    }

    fn request_paste(&self, from: Clipboard, cx: &mut Context<Self>) {
        if let Some(text) = from.read(cx) {
            cx.emit(PasteRequested(text));
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // While an input method composes text, its keys are not for the device.
        if self.composing.is_some() {
            return;
        }
        let screen = self.session.screen();
        if let Some(scroll) = keys::scroll_key(event, screen.size.rows, &screen.modes) {
            self.session.scroll(scroll);
            cx.stop_propagation();
        } else if keys::is_copy(&event.keystroke) {
            paste::copy(&self.session, &[Clipboard::Usual], cx);
            cx.stop_propagation();
        } else if keys::is_paste(&event.keystroke) {
            // Holding the key down must not paste again and again.
            if !event.is_held {
                self.request_paste(Clipboard::Usual, cx);
            }
            cx.stop_propagation();
        } else if keys::is_break(&event.keystroke) {
            // Holding the key down must not hold up what is typed next.
            if !event.is_held {
                let _ = self.session.send_break();
            }
            cx.stop_propagation();
        } else if let Some(bytes) = keys::encode_key(event, &screen.modes, &self.key_options()) {
            self.send_typed(bytes);
            // Otherwise the system would also turn the key into text.
            cx.stop_propagation();
        }
    }

    fn key_options(&self) -> KeyOptions {
        let keys = &self.settings.keys;
        KeyOptions {
            vt: self.vt_keys,
            backspace: keys.backspace,
            option_is_meta: keys.option_is_meta,
        }
    }

    fn mouse_event(
        &mut self,
        action: MouseAction,
        event: MousePosition,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) {
        if self.mouse_on_link(action, event, layout, cx) {
            return;
        }
        // A drag stays with whatever it started on.
        let on_scrollbar =
            self.selecting.is_none() && self.mouse_on_scrollbar(action, event.position, layout, cx);
        let dragging_in_program = matches!(self.mouse, Some((_, Some(_))));
        if !on_scrollbar && (dragging_in_program || !self.mouse_on_text(action, event, layout, cx))
        {
            self.mouse(action, layout.cell_at(event.position), event.held);
        }
    }

    /// The link under the mouse, unless the mouse is busy with something else.
    fn link<'a>(&self, screen: &'a Screen) -> Option<&'a WebLink> {
        let (column, row) = self.pointed?;
        let busy = self.selecting.is_some() || self.dragging_handle.is_some();
        screen.link_at(column, row).filter(|_| !busy)
    }

    /// Keeps track of what the mouse is over, and whether a click would open it.
    fn point_at(&mut self, cell: Option<(u16, u16)>, held: Modifiers, cx: &mut Context<Self>) {
        let screen = self.session.screen();
        let before = (self.link(&screen).is_some()).then_some((self.pointed, self.opens_links));
        self.pointed = cell;
        self.opens_links = held == Modifiers::secondary_key(cx);
        let now = (self.link(&screen).is_some()).then_some((self.pointed, self.opens_links));
        if now != before {
            cx.notify();
        }
    }

    /// Opens links, or returns `false` if a mouse event isn't for one. This comes before the
    /// device, because programs that use the mouse show links too.
    fn mouse_on_link(
        &mut self,
        action: MouseAction,
        event: MousePosition,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) -> bool {
        self.point_at(layout.cell_under(event.position), event.held, cx);
        let screen = self.session.screen();
        let address = self.link(&screen).map(|link| &link.address);
        match action {
            MouseAction::Press(MouseButton::Left) if self.opens_links => {
                self.pressed_link = address.cloned();
            }
            MouseAction::Release(MouseButton::Left) => {
                let pressed = self.pressed_link.take();
                if let (Some(pressed), Some(address)) = (&pressed, address)
                    && pressed == address
                {
                    cx.open_url(address);
                }
                return pressed.is_some();
            }
            // The button can also be let go where the window doesn't see it.
            MouseAction::Move(None) => self.pressed_link = None,
            _ => {}
        }
        self.pressed_link.is_some()
    }

    /// Uses a mouse event for the scroll bar, or returns `false` if it is meant for the device.
    fn mouse_on_scrollbar(
        &mut self,
        action: MouseAction,
        position: Point<Pixels>,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) -> bool {
        let screen = self.session.screen();
        let Some(bar) = layout.scrollbar(&screen) else {
            self.dragging_handle = None;
            return false;
        };
        let y = position.y - layout.scrollbar.top();
        match action {
            MouseAction::Press(MouseButton::Left) if layout.scrollbar.contains(&position) => {
                let top = px(bar.handle_top(screen.scroll_offset));
                let page = i32::from(screen.size.rows);
                if y < top {
                    self.session.scroll(Scroll::Lines(page));
                } else if y >= top + px(bar.handle_height()) {
                    self.session.scroll(Scroll::Lines(-page));
                } else {
                    self.dragging_handle = Some(y - top);
                    cx.notify();
                }
                true
            }
            MouseAction::Move(Some(MouseButton::Left)) => {
                let Some(grabbed) = self.dragging_handle else {
                    return false;
                };
                let offset = bar.offset_at((y - grabbed).into());
                self.session.scroll(Scroll::To(offset));
                true
            }
            // The button can also be let go where the window doesn't see it.
            MouseAction::Release(MouseButton::Left) | MouseAction::Move(None) => {
                let dragged = self.dragging_handle.take().is_some();
                if dragged {
                    cx.notify();
                }
                dragged
            }
            _ => false,
        }
    }

    /// Selects or pastes, or returns `false` if a mouse event is meant for the device.
    fn mouse_on_text(
        &mut self,
        action: MouseAction,
        event: MousePosition,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) -> bool {
        let screen = self.session.screen();
        if self.selecting.is_some() {
            match action {
                MouseAction::Move(Some(MouseButton::Left)) => {
                    self.drag_selection(event.position, layout, cx);
                }
                // The button can also be let go where the window doesn't see it.
                MouseAction::Release(MouseButton::Left) | MouseAction::Move(None) => {
                    self.selecting = None;
                    paste::copy(&self.session, self.clipboards_for_selection(), cx);
                }
                _ => {}
            }
            return true;
        }
        // A program that uses the mouse gets it, unless Shift is held.
        if screen.modes.mouse != MouseEvents::None && !event.held.shift {
            return false;
        }
        match action {
            MouseAction::Press(MouseButton::Left) => {
                let place = layout.place_at(event.position, &screen);
                let extends = event.held.shift
                    && event.clicks == 1
                    && screen.modes.mouse == MouseEvents::None
                    && !screen.selection.is_empty();
                if extends {
                    self.session.extend_selection(place);
                } else {
                    let kind = match event.clicks {
                        _ if event.held.alt => SelectionKind::Block,
                        0 | 1 => SelectionKind::Characters,
                        2 => SelectionKind::Words,
                        _ => SelectionKind::Lines,
                    };
                    self.session.select(kind, place);
                }
                self.selecting = Some(Selecting {
                    mouse: event.position,
                    layout: *layout,
                    scroll: None,
                });
            }
            MouseAction::Press(MouseButton::Right) => self.request_paste(Clipboard::Usual, cx),
            MouseAction::Press(MouseButton::Middle) => self.request_paste(Clipboard::Selection, cx),
            _ => {}
        }
        true
    }

    fn clipboards_for_selection(&self) -> &'static [Clipboard] {
        match self.settings.paste.copy_on_select {
            true => &[Clipboard::Usual, Clipboard::Selection],
            false => &[Clipboard::Selection],
        }
    }

    fn drag_selection(&mut self, mouse: Point<Pixels>, layout: &Layout, cx: &mut Context<Self>) {
        let place = layout.place_at(mouse, &self.session.screen());
        self.session.extend_selection(place);
        let Some(selecting) = &mut self.selecting else {
            return;
        };
        selecting.mouse = mouse;
        selecting.layout = *layout;
        if layout.lines_outside(mouse) == 0 {
            selecting.scroll = None;
        } else if selecting.scroll.is_none() {
            selecting.scroll = Some(cx.spawn(async move |this, cx| {
                while this.update(cx, |this, _| this.scroll_selection()).is_ok() {
                    cx.background_executor().timer(SELECTION_SCROLL).await;
                }
            }));
        }
    }

    fn scroll_selection(&self) {
        if let Some(Selecting { mouse, layout, .. }) = &self.selecting {
            self.session
                .scroll(Scroll::Lines(layout.lines_outside(*mouse)));
            // The screen is from before the scrolling, so this lags one step behind.
            let place = layout.place_at(*mouse, &self.session.screen());
            self.session.extend_selection(place);
        }
    }

    fn mouse(&mut self, action: MouseAction, cell: (u16, u16), held: Modifiers) {
        let button = match action {
            MouseAction::Press(button) | MouseAction::Move(Some(button)) => Some(button),
            _ => None,
        };
        let moved = self.mouse.replace((cell, button)) != Some((cell, button));
        if matches!(action, MouseAction::Move(_)) && !moved {
            return;
        }
        let modes = self.session.screen().modes;
        if let Some(bytes) = keys::encode_mouse(action, cell, held, &modes) {
            self.send(bytes);
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, layout: &Layout, cx: &mut Context<Self>) {
        self.wheel += match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => pixels.y / layout.cell.height,
        };
        // Windows can be set to scroll a page at a time, which it reports as a huge number.
        let page = f32::from(layout.grid.rows);
        let lines = self.wheel.trunc().clamp(-page, page);
        self.wheel = self.wheel.fract();
        let lines = lines as i32;
        if lines == 0 {
            return;
        }

        if event.modifiers == Modifiers::secondary_key(cx) {
            self.zoom(Some(lines.signum()), cx);
            return;
        }

        let modes = self.session.screen().modes;
        let action = if lines > 0 {
            MouseAction::WheelUp
        } else {
            MouseAction::WheelDown
        };
        let cell = layout.cell_at(event.position);
        if let Some(bytes) = keys::encode_mouse(action, cell, event.modifiers, &modes) {
            // Programs scroll several lines for each event themselves.
            let notches = (lines.unsigned_abs() as usize).div_ceil(LINES_PER_NOTCH);
            self.send(bytes.repeat(notches));
        } else if modes.alternate_screen {
            if modes.alternate_scroll {
                self.send(keys::encode_wheel_as_arrows(lines, &modes));
            }
        } else {
            self.session.scroll(Scroll::Lines(lines));
        }
    }

    fn resize(&mut self, grid: GridSize) {
        // A minimized window has no room at all. Keep the size it had.
        if grid != self.grid && grid.columns > 0 && grid.rows > 0 {
            self.grid = grid;
            self.session.resize(grid);
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = self.session.screen();
        let view = cx.entity();
        let measured = view.clone();
        let background = color(screen.colors.background);
        let link = self.link(&screen).cloned();
        let opens_link = self.opens_links && link.is_some();
        let painting = Painting {
            link,
            opens_link,
            note: Note::new(cx),
            look: self.look.clone(),
            composing: self.composing.clone(),
            active: window.is_window_active() && self.focus.is_focused(window),
            dragging: self.dragging_handle.is_some(),
            selected: cx.theme().selection,
            flash: self.flash.is_some(),
            screen,
        };
        let focus = self.focus.clone();
        div()
            .size_full()
            .relative()
            .bg(background)
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                this.point_at(this.pointed, event.modifiers, cx);
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        measured.update(cx, |this, _| {
                            let layout = Layout::new(&this.look, bounds, window);
                            this.area = Some(bounds.size);
                            this.resize(layout.grid);
                            (layout, window.insert_hitbox(bounds, HitboxBehavior::Normal))
                        })
                    },
                    move |bounds, (layout, hitbox), window, cx| {
                        painting.paint(bounds, &layout, window);
                        if opens_link {
                            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                        }
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, view.clone()),
                            cx,
                        );
                        listen_to_mouse(view, hitbox, layout, window);
                    },
                )
                .size_full(),
            )
    }
}

#[derive(Clone, Copy)]
struct MousePosition {
    position: Point<Pixels>,
    held: Modifiers,
    clicks: usize,
}

fn listen_to_mouse(
    view: Entity<TerminalView>,
    hitbox: Hitbox,
    layout: Layout,
    window: &mut Window,
) {
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &MouseDownEvent, phase, window, cx: &mut App| {
            // Not on something that covers the terminal, such as the box for finding text.
            if phase.bubble() && hitbox.is_hovered(window) {
                let action = MouseAction::Press(event.button);
                let event = MousePosition {
                    position: event.position,
                    held: event.modifiers,
                    clicks: event.click_count,
                };
                view.update(cx, |this, cx| this.mouse_event(action, event, &layout, cx));
            }
        }
    });
    window.on_mouse_event({
        let view = view.clone();
        move |event: &MouseUpEvent, phase, _, cx: &mut App| {
            // Also outside the terminal, where a drag can end.
            if phase.bubble() {
                let action = MouseAction::Release(event.button);
                let event = MousePosition {
                    position: event.position,
                    held: event.modifiers,
                    clicks: 0,
                };
                view.update(cx, |this, cx| this.mouse_event(action, event, &layout, cx));
            }
        }
    });
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &MouseMoveEvent, phase, window, cx: &mut App| {
            if phase.bubble() && (hitbox.is_hovered(window) || event.pressed_button.is_some()) {
                let action = MouseAction::Move(event.pressed_button);
                let event = MousePosition {
                    position: event.position,
                    held: event.modifiers,
                    clicks: 0,
                };
                view.update(cx, |this, cx| this.mouse_event(action, event, &layout, cx));
            } else if phase.bubble() {
                view.update(cx, |this, cx| this.point_at(None, event.modifiers, cx));
            }
        }
    });
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx: &mut App| {
        if phase.bubble() && hitbox.should_handle_scroll(window) {
            view.update(cx, |this, cx| this.wheel(event, &layout, cx));
        }
    });
}

/// One frame of the terminal.
struct Painting {
    screen: Arc<Screen>,
    look: Look,
    composing: Option<String>,
    /// The window has the keyboard.
    active: bool,
    /// The scroll bar's handle is held.
    dragging: bool,
    /// Drawn over the background of selected text.
    selected: Hsla,
    /// Lit up for the bell.
    flash: bool,
    /// Under the mouse.
    link: Option<WebLink>,
    /// A click would open it.
    opens_link: bool,
    note: Note,
}

/// The colors of the note that says where a link goes.
struct Note {
    accent: Hsla,
    background: Hsla,
    border: Hsla,
    text: Hsla,
}

impl Note {
    fn new(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            accent: theme.ring,
            background: theme.popover,
            border: theme.window_border,
            text: theme.popover_foreground,
        }
    }
}

impl Painting {
    fn paint(&self, bounds: Bounds<Pixels>, layout: &Layout, window: &mut Window) {
        // Each layer covers the one before it.
        window.paint_layer(|window| {
            for (row, run) in self.runs() {
                if let Some(background) = run.style.background {
                    let cells = layout.cells(run.column, row, run.columns);
                    window.paint_quad(fill(cells, color(background)));
                }
            }
        });
        window.paint_layer(|window| {
            let mut mark = |row: usize, columns: &Range<u16>, color: Hsla, border: Pixels| {
                let count = columns.end - columns.start;
                let cells = layout.cells(columns.start, row as u16, count);
                let quad = fill(cells, color);
                window.paint_quad(quad.border_widths(border).border_color(theme::YELLOW));
            };
            let selection = &self.screen.selection;
            for (row, matches) in self.screen.matches.iter().enumerate() {
                for columns in matches {
                    // The match that was found last is selected too.
                    let current = selection.get(row) == Some(columns);
                    let (strength, border) = if current { (0.35, 1.) } else { (0.2, 0.) };
                    let yellow = Hsla::from(theme::YELLOW);
                    mark(row, columns, yellow.opacity(strength), px(border));
                }
            }
            for (row, columns) in selection.iter().enumerate() {
                let found = (self.screen.matches.get(row)).is_some_and(|m| m.contains(columns));
                if !columns.is_empty() && !found {
                    mark(row, columns, self.selected, px(0.));
                }
            }
        });
        window.paint_layer(|window| {
            for (row, run) in self.runs() {
                let text = &self.screen.lines[usize::from(row)][run.text.clone()];
                let foreground = color(run.style.foreground);
                if !run.style.hidden {
                    let position = layout.position(run.column, row);
                    self.paint_text(text, run, foreground, position, layout, window);
                }
                paint_lines(
                    run,
                    layout.cells(run.column, row, run.columns),
                    layout,
                    window,
                );
            }
        });
        window.paint_layer(|window| {
            if let Some(cursor) = self.screen.cursor {
                self.paint_cursor(cursor, layout, window);
            }
            self.paint_scrollbar(layout, window);
            if let Some(link) = &self.link {
                self.paint_link(link, layout, window);
            }
            if self.flash {
                let light = color(self.screen.colors.foreground).opacity(0.2);
                window.paint_quad(fill(bounds, light));
            }
        });
    }

    /// Underlines a link. If a click would open it, this also says where it goes, because a program
    /// can put any text on a link.
    fn paint_link(&self, link: &WebLink, layout: &Layout, window: &mut Window) {
        let line = match self.opens_link {
            true => self.note.accent,
            false => color(self.screen.colors.foreground),
        };
        let thin = window.pixel_snap(px(1.));
        for (row, columns) in &link.cells {
            let mut cells = layout.cells(columns.start, *row, columns.end - columns.start);
            cells.origin.y += (layout.baseline + thin * 2.).min(cells.size.height - thin);
            cells.size.height = thin;
            window.paint_quad(fill(cells, line));
        }
        let (Some((first, columns)), Some((last, _))) = (link.cells.first(), link.cells.last())
        else {
            return;
        };
        if !self.opens_link {
            return;
        }

        // The start says which site it is, so a long one loses its end.
        let most = usize::from(layout.grid.columns).saturating_sub(4).max(1);
        let text = match link.address.char_indices().nth(most) {
            Some((end, _)) => format!("{}…", &link.address[..end]),
            None => link.address.to_string(),
        };
        let shaped = shape(&text, &self.look.font, self.look.size, window);
        let gap = px(6.);
        let area = size(shaped.width + gap * 2., layout.cell.height + px(2.));
        let below = last + 1 < layout.grid.rows;
        let mut origin = match below {
            true => layout.position(columns.start, last + 1),
            false => layout.position(columns.start, *first) - point(px(0.), area.height),
        };
        let right = layout.scrollbar.left() - area.width;
        origin.x = origin.x.min(right).max(layout.origin.x);
        let note = fill(Bounds::new(origin, area), self.note.background);
        window.paint_quad(note.border_widths(px(1.)).border_color(self.note.border));
        let position = origin + point(gap, px(1.));
        paint_layout(&shaped, self.note.text, position, layout, None, window);
    }

    fn paint_scrollbar(&self, layout: &Layout, window: &mut Window) {
        let Some(bar) = layout.scrollbar(&self.screen) else {
            return;
        };
        let strip = layout.scrollbar;
        let gap = px(2.);
        let handle = Bounds::new(
            strip.origin + point(gap, px(bar.handle_top(self.screen.scroll_offset))),
            size(strip.size.width - gap * 2., px(bar.handle_height())),
        );
        let strength = if self.dragging { 0.6 } else { 0.35 };
        let color = color(self.screen.colors.foreground).opacity(strength);
        window.paint_quad(fill(handle, color).corner_radii(handle.size.width / 2.));
    }

    fn runs(&self) -> impl Iterator<Item = (u16, &Run)> {
        let rows = self.screen.runs.iter().enumerate();
        rows.flat_map(|(row, runs)| runs.iter().map(move |run| (row as u16, run)))
    }

    /// Draws text with each character at its own column, whatever width its font gives it.
    fn paint_text(
        &self,
        text: &str,
        run: &Run,
        color: Hsla,
        position: Point<Pixels>,
        layout: &Layout,
        window: &mut Window,
    ) {
        let font = Font {
            weight: if run.style.bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if run.style.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
            ..self.look.font.clone()
        };
        if run.cluster {
            paint_glyphs(text, &font, self.look.size, color, position, layout, window);
            return;
        }

        let mut position = position;
        let mut rest = text;
        while let Some(first) = rest.chars().next() {
            // ASCII is shaped in one go. Anything else is shaped by itself, because it can come
            // from another font, or from a script that joins or reorders its characters.
            let ascii = rest.bytes().take_while(u8::is_ascii).count();
            let (piece, after) = rest.split_at(ascii.max(first.len_utf8()));
            if !paint_box(first, color, position, layout, window) && !piece.trim().is_empty() {
                paint_glyphs(
                    piece,
                    &font,
                    self.look.size,
                    color,
                    position,
                    layout,
                    window,
                );
            }
            position.x += layout.cell.width * piece.chars().count();
            rest = after;
        }
    }

    fn paint_cursor(&self, cursor: Cursor, layout: &Layout, window: &mut Window) {
        let columns = if cursor.wide { 2 } else { 1 };
        let mut cells = layout.cells(cursor.column, cursor.row, columns);
        let color_of_cursor = color(self.screen.colors.cursor);
        let background = color(self.screen.colors.background);

        if let Some(text) = &self.composing {
            let shaped = shape(text, &self.look.font, self.look.size, window);
            cells.size.width = shaped.width.max(cells.size.width);
            window.paint_quad(fill(cells, color_of_cursor));
            let position = cells.origin;
            paint_layout(&shaped, background, position, layout, None, window);
            return;
        }
        let thin = window.pixel_snap(px(2.));
        match cursor.shape {
            _ if !self.active => {
                window.paint_quad(outline(cells, color_of_cursor, Default::default()));
            }
            CursorShape::Block => {
                window.paint_quad(fill(cells, color_of_cursor));
                // Draw the character again, so that it can be read on the cursor.
                if let Some((text, run)) = self.character_at(cursor) {
                    self.paint_text(text, run, background, cells.origin, layout, window);
                }
            }
            CursorShape::Bar => {
                cells.size.width = thin;
                window.paint_quad(fill(cells, color_of_cursor));
            }
            CursorShape::Underline => {
                cells.origin.y += cells.size.height - thin;
                cells.size.height = thin;
                window.paint_quad(fill(cells, color_of_cursor));
            }
        }
    }

    fn character_at(&self, cursor: Cursor) -> Option<(&str, &Run)> {
        let row = usize::from(cursor.row);
        let run = self.screen.runs[row].iter().find(|run| {
            (run.column..run.column + run.columns).contains(&cursor.column) && !run.style.hidden
        })?;
        let text = &self.screen.lines[row][run.text.clone()];
        if run.cluster {
            return Some((text, run));
        }
        let index = usize::from(cursor.column - run.column);
        let (start, char) = text.char_indices().nth(index)?;
        Some((&text[start..start + char.len_utf8()], run))
    }
}

fn paint_glyphs(
    text: &str,
    font: &Font,
    size: Pixels,
    color: Hsla,
    position: Point<Pixels>,
    layout: &Layout,
    window: &mut Window,
) {
    let shaped = shape(text, font, size, window);
    let cell_width = text.is_ascii().then_some(layout.cell.width);
    paint_layout(&shaped, color, position, layout, cell_width, window);
}

/// `cell_width` puts every byte of the text in its own cell, for ASCII.
fn paint_layout(
    shaped: &LineLayout,
    color: Hsla,
    position: Point<Pixels>,
    layout: &Layout,
    cell_width: Option<Pixels>,
    window: &mut Window,
) {
    for run in &shaped.runs {
        for glyph in run.glyphs.iter() {
            let mut offset = glyph.position;
            if let Some(cell_width) = cell_width {
                offset.x = cell_width * glyph.index;
            }
            let origin = position + offset + point(px(0.), layout.baseline);
            // A glyph that can't be drawn leaves its cell empty, and the rest still appears.
            let _ = if glyph.is_emoji {
                window.paint_emoji(origin, run.font_id, glyph.id, shaped.font_size)
            } else {
                window.paint_glyph(origin, run.font_id, glyph.id, shaped.font_size, color)
            };
        }
    }
}

fn paint_box(
    char: char,
    color: Hsla,
    position: Point<Pixels>,
    layout: &Layout,
    window: &mut Window,
) -> bool {
    let scale = window.scale_factor();
    let device = |length: Pixels| (f32::from(length) * scale).round();
    let at = |x: f32, y: f32| position + point(px(x / scale), px(y / scale));
    let (width, height) = (device(layout.cell.width), device(layout.cell.height));
    boxes::shapes(char, width, height, |shape| match shape {
        Shape::Rectangle {
            left,
            top,
            right,
            bottom,
            strength,
        } => {
            let bounds = Bounds::from_corners(at(left, top), at(right, bottom));
            window.paint_quad(fill(bounds, color.opacity(strength)));
        }
        Shape::Corner {
            from,
            center,
            to,
            thickness,
        } => {
            let radius = (width / 2.).min(height / 2.).floor();
            let towards = |end: (f32, f32)| {
                let step = |end: f32, center: f32| center + (end - center).clamp(-radius, radius);
                at(step(end.0, center.0), step(end.1, center.1))
            };
            let mut path = PathBuilder::stroke(px(thickness / scale));
            path.move_to(at(from.0, from.1));
            path.line_to(towards(from));
            path.curve_to(towards(to), at(center.0, center.1));
            path.line_to(at(to.0, to.1));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }
    })
}

/// Underlines and strikethrough. They cover blank cells too, unlike the ones text comes with.
fn paint_lines(run: &Run, cells: Bounds<Pixels>, layout: &Layout, window: &mut Window) {
    let Style {
        foreground,
        underline_color,
        underline,
        strikethrough,
        ..
    } = run.style;
    let thin = window
        .pixel_snap(px(1.))
        .max(px(1. / window.scale_factor()));
    let mut line = |x: Pixels, y: Pixels, width: Pixels, color: Hsla| {
        let bounds = Bounds::new(cells.origin + point(x, y), size(width, thin));
        window.paint_quad(fill(bounds, color));
    };
    if strikethrough {
        let y = layout.baseline * 0.7;
        line(px(0.), y, cells.size.width, color(foreground));
    }
    let Some(underline) = underline else {
        return;
    };
    let color = color(underline_color.unwrap_or(foreground));
    let y = (layout.baseline + thin * 2.).min(cells.size.height - thin);
    let mut pattern = |length: Pixels| {
        let mut x = px(0.);
        while x < cells.size.width {
            line(x, y, length.min(cells.size.width - x), color);
            x += length * 2.;
        }
    };
    match underline {
        Underline::Single => line(px(0.), y, cells.size.width, color),
        Underline::Double => {
            line(px(0.), y, cells.size.width, color);
            line(px(0.), y - thin * 2., cells.size.width, color);
        }
        Underline::Dotted => pattern(thin),
        Underline::Dashed => pattern(layout.cell.width / 2.),
        Underline::Curly => window.paint_underline(
            cells.origin + point(px(0.), y - thin),
            cells.size.width,
            &UnderlineStyle {
                thickness: thin,
                color: Some(color),
                wavy: true,
            },
        ),
    }
}

/// Text arrives here after the keyboard layout and any input method.
impl EntityInputHandler for TerminalView {
    /// Pasting by way of the system, for example from its own menu.
    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            cx.emit(PasteRequested(text));
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composing.take().is_some() {
            cx.notify();
        }
        if !text.is_empty() {
            self.send_typed(text);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = (!new_text.is_empty()).then(|| new_text.to_owned());
        cx.notify();
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.composing = None;
        cx.notify();
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let text = self.composing.as_ref()?;
        Some(0..text.encode_utf16().count())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    /// Where an input method puts its window: at the cursor.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cursor = self.session.screen().cursor?;
        let layout = Layout::new(&self.look, bounds, window);
        Some(layout.cells(cursor.column, cursor.row, 1))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use gpui::{KeyContext, TestAppContext};

    use super::*;

    /// A shortcut of the kit would otherwise take keys such as Tab and Ctrl+C from the device.
    #[gpui::test]
    fn no_shortcut_takes_a_key_from_the_terminal(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            let keymap = cx.key_bindings();
            let taken = |context: &[&str]| {
                let context: Vec<_> = (context.iter())
                    .map(|name| KeyContext::parse(name).unwrap())
                    .collect();
                let keymap = keymap.borrow();
                let mut taken: Vec<_> = (keymap.bindings())
                    .filter(|binding| {
                        let (bindings, pending) =
                            keymap.bindings_for_input(binding.keystrokes(), &context);
                        pending || !bindings.is_empty()
                    })
                    .map(|binding| format!("{:?}", binding.keystrokes()))
                    .collect();
                // The kit can use the same keys as ours in another place.
                taken.sort();
                taken.dedup();
                taken
            };
            // The check works: without our bindings, the kit takes some.
            assert!(!taken(&["Root", CONTEXT]).is_empty());
            init(cx);
            assert_eq!(taken(&["Root", CONTEXT]), Vec::<String>::new());

            // Ours are on top. They must be keys that devices have no use for.
            crate::workspace::init(cx);
            let ours = taken(&["Root", crate::workspace::CONTEXT, CONTEXT]);
            // One more on macOS quits.
            let expected = if cfg!(target_os = "macos") { 26 } else { 25 };
            assert_eq!(ours.len(), expected, "{ours:?}");
        });
    }
}
