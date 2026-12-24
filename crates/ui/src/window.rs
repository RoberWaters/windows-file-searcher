//! Une la ventana de Windows con el estado, el dibujo y las tareas.

use crate::app::{Action, App, BAR, Content, Service, WIDTH};
use crate::config::{self, Config};
use crate::tasks::{News, Tasks};
use crate::usage::Usage;
use crate::view::{Look, View};
use buscador_win::calendar::calendar;
use buscador_win::desktop::{
    self, Input, Monitor, Preferences, Window as Handle, allow_foreground, monitor, take_win_s,
};
use buscador_win::process;
use buscador_win::stage::Stage;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_canvas::{GpuDevice, SwapChain};
use windows_core::{IUnknown, Result};
use windows_window::Window;

const TITLE: &str = "Buscador — ventana de búsqueda";
/// Espacio para la sombra alrededor del panel.
const MARGIN: f32 = 64.0;
/// Parpadeo del cursor, y también cada cuánto se reintenta la conexión.
const BLINK: u32 = 530;
/// Cada cuánto se buscan aplicaciones nuevas, y solo al mostrar la ventana.
const APPS_EVERY: Duration = Duration::from_secs(120);

/// Carpeta del índice de texto, dentro de la del programa.
const CONTENT: &str = "contenido";

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOPMOST: u32 = 0x8;
/// No aparece en la barra de tareas ni con Alt+Tab.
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
    /// Altura del panel ya aplicada a la composición.
    height: f32,
    /// Lo que tardó el servicio en la última búsqueda.
    pub micros: u32,
    apps_at: Instant,
}

pub fn run() -> Result<()> {
    // Una sola copia: la segunda solo muestra la primera.
    if let Some(w) = Handle::find(TITLE) {
        w.summon();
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
                .add_tray(&format!("Buscador: {}", u.config.lang.hotkey_taken()));
        }
        if u.config.win_s {
            let _ = take_win_s(u.handle);
        }
        if let Some(dir) = config::path(CONTENT) {
            if u.config.content {
                u.tasks.keep_reading(dir, u.config.folders.clone());
            } else {
                u.tasks.forget_content(dir);
            }
        }
        // Se muestra al abrir el programa, para que se vea que está en marcha.
        u.show(true);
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
            // Los mensajes que llegan durante la creación no interesan.
            let mut slot = ui.try_borrow_mut().ok()?;
            slot.as_mut()?.handle(input).then_some(0)
        })
        .create()
}

impl Ui {
    pub fn new(window: &Window) -> Result<Self> {
        let handle = Handle::new(window.hwnd());
        let config = config::load();
        // Oculta no gasta nada, y al llamarla debe responder al instante.
        process::set_full_speed(true);
        let content = config.content.then(|| config::path(CONTENT)).flatten();
        let mut app = App::new(config.lang);
        if content.is_some() {
            app.content = Content::Reading;
        }
        let tasks = Tasks::new(handle, config.lang, content)?;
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
            },
            visible: false,
            high_half: None,
            height: 0.0,
            micros: 0,
            apps_at: Instant::now(),
        };
        if ui.config.history {
            let text = config::path("uso.txt").and_then(|p| std::fs::read_to_string(p).ok());
            ui.app.usage = Some(Usage::parse(&text.unwrap_or_default()));
        }
        ui.style()?;
        ui.tasks.apps();
        ui.tasks.home();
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

    /// Dibuja el estado actual. Si la tarjeta gráfica se reinicia, vuelve a
    /// empezar una vez; un fallo repetido se reintenta con la siguiente tecla.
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
            self.view.draw(&session, &self.app, &self.look)?;
        }
        let done = g.chain.present()?;
        let h = self.app.height();
        if h != self.height {
            let k = self.scale();
            let px = |v: f32| (v * k).round();
            self.stage.arrange(px(MARGIN), px(WIDTH), px(h), k)?;
            self.height = h;
        }
        Ok(done)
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
        // Algo por encima del centro, y siempre dentro de la pantalla.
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
        self.tasks.home();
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
        self.app.reset();
        self.view.trim();
        // Así la próxima vez ya está dibujada.
        self.draw();
    }

    /// Atiende un mensaje e indica si Windows debe darlo por tratado.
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
                let l = self.config.lang;
                match self.handle.menu(&[l.show(), l.quit()]) {
                    Some(0) => self.show(true),
                    Some(_) => windows_window::quit(),
                    None => {}
                }
            }
            // Evita el pitido y el menú de sistema de la ventana.
            Input::MenuKey => {}
            Input::Char(c) => self.char(c),
            Input::Key(k) => {
                // Alt+F4 lo atiende Windows, que cerraría el programa: aquí solo
                // oculta la ventana.
                if k.alt && k.code == 0x73 {
                    self.hide();
                    return true;
                }
                let actions = self.app.key(k);
                self.act(actions);
                // Windows convierte las teclas en caracteres aparte.
                return !k.alt;
            }
            Input::MouseMove(x, y) => {
                let (x, y) = self.inside(x, y);
                let hover = self.app.row_at(x, y);
                if hover != self.app.hover {
                    self.app.hover = hover;
                    self.draw();
                }
            }
            Input::MouseDown(x, y) => self.click(x, y),
            Input::Wheel(n) => {
                self.app.scroll_by(-n * 90.0);
                self.draw();
            }
        }
        true
    }

    fn inside(&self, x: f32, y: f32) -> (f32, f32) {
        let k = self.scale();
        (x / k - MARGIN, y / k - MARGIN)
    }

    fn click(&mut self, x: f32, y: f32) {
        let (x, y) = self.inside(x, y);
        if !(0.0..WIDTH).contains(&x) || !(0.0..self.app.height()).contains(&y) {
            // La sombra pertenece a la ventana, pero para quien la usa es fuera.
            self.hide();
        } else if y < BAR {
            let at = self.view.caret_at(&self.app, x);
            self.app.field.place(at, false);
            self.act(Vec::new());
        } else if let Some(row) = self.app.row_at(x, y) {
            let actions = self.app.click(row);
            self.act(actions);
        }
    }

    pub fn char(&mut self, unit: u16) {
        // Los caracteres fuera del plano básico llegan en dos mitades.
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
        // Con una respuesta en camino, los iconos se dibujan junto a ella: hacerlo
        // antes la retrasaría un fotograma entero.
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
                    // Al volver el servicio, o completarse el índice, se repite
                    // la búsqueda que estuviera escrita.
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
