//! Ties the Windows window to the state, the drawing and the tasks.

use crate::app::{Action, App, BAR, Content, PAGE_DOWN, PAGE_UP, Service, WIDTH};
use crate::config::{self, Config};
use crate::panel::{Change, Panel};
use crate::tasks::{News, Tasks, USAGE};
use crate::usage::Usage;
use crate::view::{Look, PANE, View, on_gear};
use buscador_win::calendar::calendar;
use buscador_win::desktop::{
    self, Input, Monitor, Preferences, Window as Handle, allow_foreground, double_click_time,
    monitor, take_win_s,
};
use buscador_win::process;
use buscador_win::setup::{WINDOW_TITLE as TITLE, set_startup, startup_link};
use buscador_win::shell::Shell;
use buscador_win::stage::Stage;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_canvas::{GpuDevice, SwapChain};
use windows_core::{IUnknown, Result};
use windows_window::Window;

/// Room for the shadow around the panel.
const MARGIN: f32 = 64.0;
/// Caret blink, and also how often the connection is retried.
const BLINK: u32 = 530;
/// How often new applications are looked for, and only when showing the window.
const APPS_EVERY: Duration = Duration::from_secs(120);

/// Folder of the text index, inside the program's folder.
const CONTENT: &str = "content";

/// Ctrl and this key open the settings.
const COMMA: u16 = 0xBC;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOPMOST: u32 = 0x8;
/// It does not appear in the taskbar or with Alt+Tab.
const WS_EX_TOOLWINDOW: u32 = 0x80;

struct Graphics {
    chain: SwapChain,
    _device: GpuDevice,
}

pub struct Ui {
    pub handle: Handle,
    config: Config,
    pub app: App,
    pub tasks: Tasks,
    view: View,
    preferences: Preferences,
    stage: Stage,
    graphics: Option<Graphics>,
    monitor: Monitor,
    look: Look,
    visible: bool,
    high_half: Option<u16>,
    /// Panel height already applied to the composition.
    height: f32,
    /// How long the service took in the last search.
    pub micros: u32,
    apps_at: Instant,
    /// The settings, while they are open.
    pub panel: Option<Panel>,
    /// When and where the last click was, to recognise a double click.
    clicked: Option<(Instant, f32, f32)>,
    /// Horizontal position of the pointer.
    pointer: f32,
}

/// Opens the program; with `visible`, it also shows the window.
pub fn run(visible: bool) -> Result<()> {
    // A single copy: the second one only shows the first.
    if let Some(w) = Handle::find(TITLE) {
        if visible {
            w.summon();
        }
        return Ok(());
    }
    let ui: Rc<RefCell<Option<Ui>>> = Rc::default();
    let window = create(&ui)?;
    {
        let mut slot = ui.borrow_mut();
        let u = slot.insert(Ui::new(&window)?);
        u.handle.add_tray("Buscador");
        if u.handle.register(u.config.shortcut).is_err() {
            u.handle.remove_tray();
            u.handle
                .add_tray(&format!("Buscador: {}", u.app.lang.hotkey_taken()));
        }
        if u.config.win_s {
            let _ = take_win_s(Some(u.handle));
        }
        if let Some(dir) = config::path(CONTENT) {
            if u.config.content {
                u.tasks.keep_reading(dir, u.config.folders.clone());
            } else {
                u.tasks.forget_content(dir);
            }
        }
        // This way it can be seen that it is running.
        if visible {
            u.show(true);
        }
    }
    windows_window::run();
    if let Some(u) = ui.borrow().as_ref() {
        u.handle.remove_tray();
    }
    Ok(())
}

pub fn create(ui: &Rc<RefCell<Option<Ui>>>) -> Result<Window> {
    let ui = ui.clone();
    Window::new(TITLE)
        .style(WS_POPUP)
        .ex_style(WS_EX_TOPMOST | WS_EX_TOOLWINDOW)
        .no_redirection_bitmap()
        .visible(false)
        .on_message(move |_, message, w, l| {
            let input = desktop::decode(message, w, l)?;
            // Messages that arrive during creation are of no interest.
            let mut slot = ui.try_borrow_mut().ok()?;
            slot.as_mut()?.handle(input).then_some(0)
        })
        .create()
}

impl Ui {
    pub fn new(window: &Window) -> Result<Self> {
        let handle = Handle::new(window.hwnd());
        let config = config::load();
        // Hidden it uses nothing, and when called it must respond instantly.
        process::set_full_speed(true);
        let mut app = App::new(config.lang());
        app.one_click = config.one_click;
        app.click_previews = config.preview;
        let mut tasks = Tasks::new(handle)?;
        if config.content
            && let Some(dir) = config::path(CONTENT)
        {
            app.content = Content::Reading;
            tasks.use_content(dir);
        }
        let mut ui = Ui {
            handle,
            config,
            app,
            tasks,
            view: View::new(),
            preferences: Preferences::new(),
            stage: Stage::new(handle)?,
            graphics: None,
            monitor: monitor(),
            look: Look {
                dark: true,
                blurred: false,
                caret: true,
                gear: false,
            },
            visible: false,
            high_half: None,
            height: 0.0,
            micros: 0,
            apps_at: Instant::now(),
            panel: None,
            clicked: None,
            pointer: 0.0,
        };
        if ui.config.history {
            let text = config::path(USAGE).and_then(|p| std::fs::read_to_string(p).ok());
            ui.app.usage = Some(Usage::parse(&text.unwrap_or_default()));
        }
        ui.style()?;
        ui.tasks.apps();
        ui.tasks.home(ui.app.lang);
        ui.recent();
        ui.tasks.check();
        ui.draw();
        Ok(ui)
    }

    fn scale(&self) -> f32 {
        self.monitor.dpi as f32 / 96.0
    }

    fn style(&mut self) -> Result<()> {
        self.look.dark = self.config.dark.unwrap_or_else(|| self.preferences.dark());
        let wanted = self.preferences.transparency();
        self.look.blurred = self.stage.blur(wanted, self.look.dark)?;
        Ok(())
    }

    fn graphics(&mut self) -> Result<()> {
        let dpi = self.monitor.dpi as f32;
        let k = self.scale();
        let size = |v: f32| (v * k).ceil() as u32;
        let (w, h) = (size(WIDTH), size(App::MAX_HEIGHT));
        let device = GpuDevice::new_or_warp()?;
        let mut chain = device.create_swap_chain(w, h)?;
        chain.set_dpi(dpi, dpi);
        let surface: IUnknown = chain.to_interface()?;
        self.stage.set_content(&surface, w as f32, h as f32)?;
        self.view.device_lost();
        self.height = 0.0;
        self.graphics = Some(Graphics {
            chain,
            _device: device,
        });
        Ok(())
    }

    /// Draws the current state. If the graphics card resets, it starts over once;
    /// a repeated failure is retried with the next key.
    pub fn draw(&mut self) {
        for _ in 0..2 {
            if self.graphics.is_none() && self.graphics().is_err() {
                return;
            }
            if matches!(self.paint(), Ok(true)) {
                break;
            }
            self.graphics = None;
        }
        for path in self.view.take_missing() {
            self.tasks.icon(path);
        }
    }

    fn paint(&mut self) -> Result<bool> {
        let Some(g) = &mut self.graphics else {
            return Ok(false);
        };
        {
            let session = g.chain.begin_draw()?;
            self.view
                .draw(&session, &self.app, self.panel.as_ref(), &self.look)?;
        }
        let done = g.chain.present()?;
        let h = self.panel_height();
        if h != self.height {
            let k = self.scale();
            let px = |v: f32| (v * k).round();
            self.stage.arrange(px(MARGIN), px(WIDTH), px(h), k)?;
            self.height = h;
        }
        Ok(done)
    }

    fn panel_height(&self) -> f32 {
        match &self.panel {
            Some(p) => BAR + p.height(),
            None => self.app.height(),
        }
    }

    pub fn show(&mut self, focus: bool) {
        let m = monitor();
        if m.dpi != self.monitor.dpi {
            self.graphics = None;
        }
        self.monitor = m;
        let _ = self.style();
        let k = self.scale();
        let px = |v: f32| (v * k).round() as i32;
        let (w, h) = (px(WIDTH + 2.0 * MARGIN), px(App::MAX_HEIGHT + 2.0 * MARGIN));
        let x = m.x + (m.width - w) / 2;
        // Somewhat above the centre, and always within the screen.
        let free = (m.height - px(App::MAX_HEIGHT)).max(0);
        let y = m.y + (free * 2 / 5).min(m.height / 4) - px(MARGIN);
        self.handle.place(x, y, w, h);
        self.look.caret = true;
        self.draw();
        if focus {
            self.handle.show();
        } else {
            self.handle.show_quietly();
        }
        self.visible = true;
        self.handle.set_timer(Some(BLINK));
        self.app.calendar = calendar();
        self.tasks.check();
        self.tasks.home(self.app.lang);
        self.recent();
        if self.apps_at.elapsed() > APPS_EVERY {
            self.apps_at = Instant::now();
            self.tasks.apps();
        }
    }

    fn recent(&self) {
        if let Some(u) = &self.app.usage {
            self.tasks.recent(u.paths());
        }
    }

    pub fn hide(&mut self) {
        self.handle.hide();
        self.handle.set_timer(None);
        self.visible = false;
        // The settings never appear by themselves the next time.
        self.panel = None;
        self.clicked = None;
        self.look.gear = false;
        self.app.reset();
        self.view.trim();
        // This way it is already drawn next time.
        self.draw();
    }

    /// Handles a message and says whether Windows should consider it dealt with.
    pub fn handle(&mut self, input: Input) -> bool {
        match input {
            Input::Summon if self.visible => self.hide(),
            Input::Summon | Input::TrayClick => self.show(true),
            Input::Deactivated => {
                if self.visible {
                    self.hide();
                }
                return false;
            }
            Input::News => self.news(),
            Input::Timer => {
                self.look.caret = !self.look.caret;
                if self.app.service != Service::Ready {
                    self.tasks.check();
                }
                self.draw();
            }
            Input::Settings => {
                let _ = self.style();
                self.draw();
                return false;
            }
            Input::TrayMenu => {
                let l = self.app.lang;
                match self.handle.menu(&[l.show(), l.settings(), l.quit()]) {
                    Some(0) => self.show(true),
                    Some(1) => {
                        self.show(true);
                        self.open_settings();
                    }
                    Some(_) => windows_window::quit(),
                    None => {}
                }
            }
            // Prevents the beep and the window's system menu.
            Input::MenuKey => {}
            Input::Char(_) if self.panel.is_some() => {}
            Input::Char(c) => self.char(c),
            Input::Key(k) => {
                // Alt+F4 is handled by Windows, which would close the program: here it only
                // hides the window.
                if k.alt && k.code == 0x73 {
                    self.hide();
                    return true;
                }
                self.clicked = None;
                if let Some(p) = &mut self.panel {
                    let change = p.key(k);
                    self.apply(change);
                } else if k.code == COMMA && k.ctrl && !k.alt {
                    self.open_settings();
                } else if self.app.preview.is_some() && matches!(k.code, PAGE_UP | PAGE_DOWN) {
                    self.scroll_preview(if k.code == PAGE_DOWN { 300.0 } else { -300.0 });
                } else {
                    let actions = self.app.key(k);
                    self.act(actions);
                }
                // Windows turns keys into characters separately.
                return !k.alt;
            }
            Input::MouseMove(x, y) => {
                let (x, y) = self.inside(x, y);
                let gear = on_gear(x, y);
                let mut changed = gear != self.look.gear;
                self.look.gear = gear;
                let (hover, now) = match &mut self.panel {
                    Some(p) => (p.line_at(y - BAR), &mut p.hover),
                    None => (self.app.row_at(x, y), &mut self.app.hover),
                };
                changed |= hover != *now;
                *now = hover;
                self.pointer = x;
                if changed {
                    self.draw();
                }
            }
            Input::MouseDown(x, y) => self.click(x, y),
            Input::Wheel(n) => {
                let d = -n * 90.0;
                if let Some(p) = &mut self.panel {
                    p.scroll_by(d);
                    self.draw();
                } else if self.app.preview.is_some() && self.pointer > self.app.list_width() {
                    self.scroll_preview(d);
                } else {
                    self.app.scroll_by(d);
                    self.draw();
                }
            }
        }
        true
    }

    fn inside(&self, x: f32, y: f32) -> (f32, f32) {
        let k = self.scale();
        (x / k - MARGIN, y / k - MARGIN)
    }

    pub fn click(&mut self, x: f32, y: f32) {
        let (x, y) = self.inside(x, y);
        let near = |a: f32, b: f32| (a - b).abs() < 4.0;
        let double = self.clicked.take().is_some_and(|(at, x0, y0)| {
            at.elapsed() < double_click_time() && near(x, x0) && near(y, y0)
        });
        if !(0.0..WIDTH).contains(&x) || !(0.0..self.panel_height()).contains(&y) {
            // The shadow belongs to the window, but to the user it is outside.
            self.hide();
        } else if on_gear(x, y) {
            if self.panel.take().is_none() {
                self.open_settings();
            }
            self.draw();
        } else if let Some(p) = &mut self.panel {
            let change = if y < BAR {
                Some(Change::Close)
            } else {
                p.click(x, y - BAR)
            };
            self.apply(change);
        } else if y < BAR {
            let at = self.view.caret_at(&self.app, x);
            self.app.field.place(at, false);
            self.act(Vec::new());
        } else if let Some(forward) = self.app.pager_at(x, y) {
            let actions = self.app.turn_page(forward);
            self.act(actions);
        } else if double {
            // The preview may have appeared under the pointer after the first click.
            // With one click to open, the second one is not for what came next.
            if !self.app.one_click {
                let actions = self.app.double_click();
                self.act(actions);
            }
        } else if let Some(row) = self.app.row_at(x, y) {
            self.clicked = Some((Instant::now(), x, y));
            let actions = self.app.click(row);
            self.act(actions);
        } else if self.app.preview.is_some() && x > self.app.list_width() {
            self.clicked = Some((Instant::now(), x, y));
        }
    }

    fn scroll_preview(&mut self, d: f32) {
        let actions = self.app.scroll_preview(d, self.view.page_hidden());
        self.act(actions);
    }

    // --- Settings ---

    pub fn open_settings(&mut self) {
        let startup = startup_link().is_ok_and(|l| l.exists());
        self.panel = Some(Panel::new(self.config.clone(), startup));
        self.draw();
    }

    /// Applies what was changed in the settings, at once.
    fn apply(&mut self, change: Option<Change>) {
        match change {
            None => {}
            Some(Change::Close) => self.panel = None,
            Some(Change::Startup(on)) => {
                let program = std::env::current_exe();
                if program.and_then(|p| set_startup(on, &p)).is_err()
                    && let Some(p) = &mut self.panel
                {
                    p.startup = !on;
                    p.build();
                }
            }
            Some(Change::ClearHistory) => {
                self.app.usage = Some(Usage::default());
                self.tasks.remember(String::new());
                self.app.catalog.set_recent(Vec::new());
            }
            Some(Change::AddFolder) => {
                let folder = Shell::new().ok().and_then(|s| s.pick_folder(self.handle));
                self.handle.show();
                if let (Some(f), Some(p)) = (folder, &mut self.panel) {
                    let change = p.add_folder(f);
                    self.apply(change);
                }
            }
            Some(Change::Config(new)) => self.configure(*new),
        }
        self.draw();
    }

    fn configure(&mut self, mut new: Config) {
        let old = self.config.clone();
        if new.shortcut != old.shortcut && self.handle.register(new.shortcut).is_err() {
            let _ = self.handle.register(old.shortcut);
            new.shortcut = old.shortcut;
            if let Some(p) = &mut self.panel {
                p.config.shortcut = old.shortcut;
                p.taken = true;
                p.build();
            }
        }
        if new.win_s != old.win_s {
            let _ = take_win_s(new.win_s.then_some(self.handle));
        }
        if new.history != old.history {
            self.app.usage = new.history.then(Usage::default);
            self.tasks.remember(String::new());
            self.app.catalog.set_recent(Vec::new());
        }
        if (new.content, &new.folders) != (old.content, &old.folders)
            && let Some(dir) = config::path(CONTENT)
        {
            if !new.content {
                self.app.content = Content::Off;
                self.tasks.forget_content(dir);
            } else {
                if !old.content {
                    self.app.content = Content::Reading;
                    self.tasks.use_content(dir.clone());
                }
                self.tasks.keep_reading(dir, new.folders.clone());
            }
        }
        self.app.one_click = new.one_click;
        self.app.click_previews = new.preview;
        self.config = new;
        let lang = self.config.lang();
        if lang != self.app.lang {
            self.app.set_lang(lang);
            self.tasks.home(lang);
        }
        let _ = self.style();
        let _ = self.config.save();
    }

    pub fn char(&mut self, unit: u16) {
        // Characters outside the basic plane arrive in two halves.
        let units: Vec<u16> = self.high_half.take().into_iter().chain([unit]).collect();
        if (0xD800..0xDC00).contains(&unit) {
            self.high_half = Some(unit);
            return;
        }
        if let Ok(s) = String::from_utf16(&units)
            && !s.chars().any(char::is_control)
        {
            let actions = self.app.insert(&s);
            self.act(actions);
        }
    }

    pub fn act(&mut self, actions: Vec<Action>) {
        let mut hide = false;
        for a in actions {
            match a {
                Action::Search { id, text } => {
                    let calendar = self.app.calendar;
                    self.tasks.inside(id, text.clone(), calendar);
                    self.tasks.search(id, text);
                }
                Action::List { id, path } => self.tasks.list(id, path),
                Action::Preview { id, path, page } => {
                    let width = (PANE * self.scale()).round() as u32;
                    self.tasks.preview(id, path, page, width);
                }
                Action::Open(p) => {
                    allow_foreground();
                    self.tasks.open(p);
                }
                Action::Reveal(p) => {
                    allow_foreground();
                    self.tasks.reveal(p);
                }
                Action::Copy(s) => {
                    let _ = self.handle.copy(&s);
                }
                Action::Paste => {
                    if let Some(s) = self.handle.paste() {
                        let more = self.app.insert(&s);
                        self.act(more);
                    }
                }
                Action::Remember => {
                    if let Some(u) = &self.app.usage {
                        self.tasks.remember(u.text());
                    }
                }
                Action::Hide => hide = true,
            }
        }
        if hide {
            self.hide();
        } else {
            self.look.caret = true;
            self.draw();
        }
    }

    pub fn news(&mut self) {
        let all = self.tasks.news();
        if all.is_empty() {
            return;
        }
        // With an answer on the way, icons are drawn together with it: doing so
        // earlier would delay it a whole frame.
        let only_data = |n: &News| matches!(n, News::Icon { .. } | News::Apps(_) | News::Recent(_));
        let waiting = self.app.waiting();
        let mut changed = all
            .iter()
            .any(|n| !matches!(n, News::Inside { .. }) && !(waiting && only_data(n)));
        let mut actions = Vec::new();
        for n in all {
            match n {
                News::Results {
                    id,
                    total,
                    items,
                    micros,
                } => {
                    self.micros = micros;
                    if self.app.service == Service::Offline {
                        self.app.set_service(Service::Ready);
                    }
                    actions.extend(self.app.set_results(id, total, &items));
                }
                News::Inside {
                    id,
                    total,
                    list,
                    complete,
                } => {
                    self.app.content = if complete {
                        Content::Ready
                    } else {
                        Content::Reading
                    };
                    if let Some(more) = self.app.set_inside(id, total, list) {
                        actions.extend(more);
                        changed = true;
                    }
                }
                News::Indexing(busy) => {
                    // When the service comes back, or the index is completed, whatever
                    // search was typed is repeated.
                    let again = self.app.retry();
                    self.app.set_service(if busy {
                        Service::Indexing
                    } else {
                        Service::Ready
                    });
                    actions.extend(again);
                }
                News::Offline => self.app.set_service(Service::Offline),
                News::Listing { id, list } => actions.extend(self.app.set_listing(id, list)),
                News::Icon { path, pixels } => self.view.set_icon(path, pixels),
                News::Preview { id, glance } => self.app.set_preview(id, glance),
                News::Home { favorites, drives } => self.app.set_home(favorites, drives),
                News::Apps(all) => self.app.catalog.set_apps(all),
                News::Recent(all) => self.app.catalog.set_recent(all),
            }
        }
        if changed {
            self.act(actions);
        }
    }
}
