//! Dibujo de la ventana.

use crate::app::{App, BAR, FOOT, PAD, Row, WIDTH};
use crate::files::{Entry, Kind, location};
use crate::lang::Lang;
use buscador_win::desktop::{Local, local_time};
use buscador_win::shell::{Known, Pixels};
use buscador_win::stage::RADIUS;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};
use windows_canvas::{
    Bitmap, Brush, ColorF, DrawingSession, Ellipse, GradientStop, Rect, Result, RoundedRect,
    Vector2,
};
use windows_text::{
    FontCollection, FontStyle, FontWeight, ParagraphAlignment, TextAlignment, TextFormat,
    TextLayout, Trimming, WordWrapping,
};

const MARGIN: f32 = 20.0;
/// Donde empieza el texto de la búsqueda.
const TEXT_X: f32 = 56.0;

#[derive(Clone, Copy)]
pub struct Theme {
    background: ColorF,
    /// Fondo cuando no hay desenfoque detrás.
    solid: ColorF,
    text: ColorF,
    secondary: ColorF,
    faint: ColorF,
    line: ColorF,
    border: ColorF,
    hover: ColorF,
    chip: ColorF,
    accent: ColorF,
}

const fn gray(v: f32, a: f32) -> ColorF {
    ColorF::new(v, v, v, a)
}

const DARK: Theme = Theme {
    background: ColorF::new(0.11, 0.11, 0.12, 0.74),
    solid: ColorF::new(0.14, 0.14, 0.15, 1.0),
    text: gray(1.0, 0.92),
    secondary: gray(1.0, 0.58),
    faint: gray(1.0, 0.34),
    line: gray(1.0, 0.10),
    border: gray(1.0, 0.20),
    hover: gray(1.0, 0.07),
    chip: gray(1.0, 0.13),
    accent: ColorF::from_rgb8(10, 108, 230),
};

const LIGHT: Theme = Theme {
    background: ColorF::new(0.965, 0.965, 0.975, 0.78),
    solid: ColorF::new(0.965, 0.965, 0.975, 1.0),
    text: gray(0.0, 0.87),
    secondary: gray(0.0, 0.56),
    faint: gray(0.0, 0.36),
    line: gray(0.0, 0.10),
    border: gray(0.0, 0.16),
    hover: gray(0.0, 0.05),
    chip: gray(0.0, 0.08),
    accent: ColorF::from_rgb8(0, 106, 232),
};

/// Tipos de letra de la ventana, en el orden de [`Fonts::formats`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Font {
    Query,
    Name,
    Small,
    Right,
    Header,
    Note,
    Badge,
    Glyph,
    BigGlyph,
    TinyGlyph,
}

/// Textos ya compuestos que se guardan como máximo.
const LAYOUTS: usize = 1_000;

/// Tipo de letra, ancho y alto de un texto compuesto.
type Shape = (Font, [u32; 2]);

struct Fonts {
    formats: [TextFormat; 10],
    /// Componer un texto cuesta mucho más que dibujarlo, y de una letra a la
    /// siguiente casi todos se repiten.
    layouts: RefCell<HashMap<Shape, HashMap<String, Rc<TextLayout>>>>,
    count: Cell<usize>,
}

impl Fonts {
    fn layout(&self, text: &str, f: Font, width: f32, height: f32) -> Rc<TextLayout> {
        let mut all = self.layouts.borrow_mut();
        if self.count.get() >= LAYOUTS {
            all.clear();
            self.count.set(0);
        }
        let same = all
            .entry((f, [width.to_bits(), height.to_bits()]))
            .or_default();
        if let Some(l) = same.get(text) {
            return l.clone();
        }
        let l = TextLayout::new(text, &self.formats[f as usize], width, height);
        self.count.set(self.count.get() + 1);
        same.entry(text.to_owned()).or_insert(Rc::new(l)).clone()
    }

    fn width(&self, text: &str, f: Font) -> f32 {
        self.layout(text, f, 4000.0, 100.0)
            .metrics()
            .width_including_trailing_whitespace
    }
}

/// Todo lo que se reutiliza entre un dibujo y otro.
pub struct View {
    fonts: Fonts,
    /// Iconos de programas. `None` mientras se cargan o si no tienen.
    icons: HashMap<PathBuf, Option<Icon>>,
    /// Los que han hecho falta y aún no se han pedido.
    missing: Vec<PathBuf>,
}

struct Icon {
    pixels: Pixels,
    /// Copia en la tarjeta gráfica; se vuelve a crear si esta se pierde.
    bitmap: Option<Bitmap>,
}

pub struct Look {
    pub dark: bool,
    pub blurred: bool,
    pub caret: bool,
}

struct Pen<'a, 'b> {
    s: &'a DrawingSession<'b>,
    brush: Brush,
    f: &'a Fonts,
}

impl Pen<'_, '_> {
    fn color(&self, c: ColorF) -> &Brush {
        self.brush.set_color(c);
        &self.brush
    }

    fn text(&self, text: &str, f: Font, r: Rect, c: ColorF) {
        if r.width() > 0.0 && !text.is_empty() {
            let l = self.f.layout(text, f, r.width(), r.height());
            let at = Vector2::new(r.left, r.top);
            self.s.draw_text_layout(at, &l, self.color(c));
        }
    }

    fn round(&self, r: Rect, radius: f32, c: ColorF) {
        self.s
            .fill_rounded_rect(&RoundedRect::uniform(r, radius), self.color(c));
    }

    /// Rectángulo redondeado con un degradado vertical.
    fn gradient(&self, r: Rect, radius: f32, top: ColorF, bottom: ColorF) -> Result<()> {
        let stops = [GradientStop::new(0.0, top), GradientStop::new(1.0, bottom)];
        let (a, b) = (Vector2::new(r.left, r.top), Vector2::new(r.left, r.bottom));
        let g = self.s.create_linear_gradient(a, b, &stops)?;
        self.s
            .fill_rounded_rect(&RoundedRect::uniform(r, radius), &g);
        Ok(())
    }
}

/// Parte de `r`, en fracciones de su tamaño.
fn part(r: Rect, x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_xywh(
        r.left + r.width() * x,
        r.top + r.height() * y,
        r.width() * w,
        r.height() * h,
    )
}

const fn rgb(v: u32) -> ColorF {
    ColorF::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

impl View {
    pub fn new() -> Self {
        let all = FontCollection::system();
        let pick = |options: &[&'static str]| {
            *options
                .iter()
                .find(|n| {
                    all.find(n, FontWeight::NORMAL, FontStyle::default())
                        .is_some()
                })
                .unwrap_or(&"Segoe UI")
        };
        let ui = pick(&["Segoe UI Variable Text", "Segoe UI Variable"]);
        let display = pick(&["Segoe UI Variable Display", "Segoe UI Variable"]);
        let symbols = pick(&["Segoe Fluent Icons", "Segoe MDL2 Assets"]);
        let line = |family, size| {
            TextFormat::new(family, size)
                .with_word_wrapping(WordWrapping::NoWrap)
                .with_paragraph_alignment(ParagraphAlignment::Center)
                .with_trimming(Trimming::Character)
        };
        let symbol = |size| {
            TextFormat::new(symbols, size)
                .with_word_wrapping(WordWrapping::NoWrap)
                .with_alignment(TextAlignment::Center)
                .with_paragraph_alignment(ParagraphAlignment::Center)
        };
        let formats = [
            line(display, 23.0),
            line(ui, 14.0),
            line(ui, 12.0),
            line(ui, 12.0).with_alignment(TextAlignment::Trailing),
            line(ui, 12.0).with_weight(FontWeight::SEMI_BOLD),
            line(ui, 14.0).with_alignment(TextAlignment::Center),
            line(ui, 7.5)
                .with_weight(FontWeight::BOLD)
                .with_alignment(TextAlignment::Center)
                .with_trimming(Trimming::None),
            symbol(12.0),
            symbol(20.0),
            symbol(9.0),
        ];
        View {
            fonts: Fonts {
                formats,
                layouts: RefCell::default(),
                count: Cell::new(0),
            },
            icons: HashMap::new(),
            missing: Vec::new(),
        }
    }

    pub fn take_missing(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.missing)
    }

    pub fn set_icon(&mut self, path: PathBuf, pixels: Option<Pixels>) {
        let icon = pixels.map(|pixels| Icon {
            pixels,
            bitmap: None,
        });
        self.icons.insert(path, icon);
    }

    /// Olvida lo guardado en la tarjeta gráfica.
    pub fn device_lost(&mut self) {
        for i in self.icons.values_mut().flatten() {
            i.bitmap = None;
        }
    }

    /// Evita que los iconos vistos ocupen cada vez más.
    pub fn trim(&mut self) {
        if self.icons.len() > 200 {
            self.icons.clear();
        }
    }

    /// Posición del texto más cercana a la coordenada horizontal `x`.
    pub fn caret_at(&self, app: &App, x: f32) -> usize {
        self.fonts
            .layout(app.field.text(), Font::Query, 4000.0, BAR)
            .hit_test_point(Vector2::new(
                x - self.text_x(app) + self.shift(app),
                BAR / 2.0,
            ))
            .caret_position()
    }

    fn text_x(&self, app: &App) -> f32 {
        match &app.place {
            Some(p) => TEXT_X - 6.0 + self.fonts.width(&p.name, Font::Name).min(CHIP) + 44.0 + 12.0,
            None => TEXT_X,
        }
    }

    /// Desplazamiento del texto para que se vea el cursor si no cabe entero.
    fn shift(&self, app: &App) -> f32 {
        let before = &app.field.text()[..app.field.caret()];
        let room = WIDTH - self.text_x(app) - MARGIN - 4.0;
        (self.fonts.width(before, Font::Query) - room).max(0.0)
    }

    pub fn draw(&mut self, s: &DrawingSession, app: &App, look: &Look) -> Result<()> {
        let t = if look.dark { DARK } else { LIGHT };
        s.clear(ColorF::TRANSPARENT);
        let pen = Pen {
            s,
            brush: s.create_solid_brush(t.text)?,
            f: &self.fonts,
        };
        let h = app.height();
        let all = Rect::from_xywh(0.0, 0.0, WIDTH, h);
        let background = if look.blurred { t.background } else { t.solid };
        pen.round(all, RADIUS, background);

        self.bar(&pen, &t, app, look.caret)?;
        let list = app.list_height();
        if list > 0.0 {
            s.fill_rect(
                &Rect::from_xywh(0.0, BAR - 1.0, WIDTH, 1.0),
                pen.color(t.line),
            );
            self.list(&pen, &t, app)?;
            if app.foot_height() > 0.0 {
                self.foot(&pen, &t, app, BAR + list);
            }
        }
        // El borde va por dentro, porque lo de fuera se recorta.
        let edge = RoundedRect::uniform(Rect::new(0.5, 0.5, WIDTH - 0.5, h - 0.5), RADIUS - 0.5);
        s.draw_rounded_rect(&edge, pen.color(t.border), 1.0);

        // Los iconos que falten se piden una sola vez.
        for (i, top, height) in app.layout() {
            let y = top - app.scroll;
            if y + height > 0.0
                && y < list
                && let Some(Row::Entry(e)) = app.rows.get(i)
                && e.own_icon()
                && !self.icons.contains_key(&e.path)
            {
                self.icons.insert(e.path.clone(), None);
                self.missing.push(e.path.clone());
            }
        }
        for i in self.icons.values_mut().flatten() {
            if i.bitmap.is_none() {
                let p = &i.pixels;
                i.bitmap = Some(s.create_bitmap(&p.data, p.width, p.height)?);
            }
        }
        Ok(())
    }

    fn bar(&self, pen: &Pen, t: &Theme, app: &App, caret: bool) -> Result<()> {
        let icon = Rect::from_xywh(MARGIN, 0.0, 24.0, BAR);
        pen.text(SEARCH, Font::BigGlyph, icon, t.secondary);
        let x = self.text_x(app);
        if let Some(p) = &app.place {
            let chip = Rect::from_xywh(TEXT_X - 6.0, BAR / 2.0 - 16.0, x - TEXT_X - 6.0, 32.0);
            pen.round(chip, 10.0, t.chip);
            let i = Rect::from_xywh(chip.left + 9.0, BAR / 2.0 - 10.0, 20.0, 20.0);
            draw_icon(pen, p, i, None)?;
            let name = Rect::new(chip.left + 35.0, chip.top, chip.right - 6.0, chip.bottom);
            pen.text(&p.name, Font::Name, name, t.text);
        }

        let room = Rect::new(x, 0.0, WIDTH - MARGIN, BAR);
        let text = app.field.text();
        let shift = self.shift(app);
        let layout = pen.f.layout(text, Font::Query, 4000.0, BAR);
        let at = |i: usize| match i {
            0 => 0.0,
            // El final de un texto se mide desde su último carácter.
            i => {
                let last = text[..i].char_indices().next_back().map_or(0, |c| c.0);
                layout.caret_bounds(last, true).left
            }
        };
        pen.s.with_clip(&room, || {
            let origin = x - shift;
            let sel = app.field.selection();
            if !sel.is_empty() {
                let (a, b) = (origin + at(sel.start), origin + at(sel.end));
                let mut c = t.accent;
                c.a = 0.35;
                pen.round(Rect::new(a, 17.0, b, BAR - 17.0), 4.0, c);
            }
            if text.is_empty() {
                let hint = match app.place {
                    Some(_) => app.lang.filter(),
                    None => app.lang.search(),
                };
                let r = Rect::new(room.left + 4.0, room.top, room.right, room.bottom);
                pen.text(hint, Font::Query, r, t.faint);
            } else {
                pen.s
                    .draw_text_layout(Vector2::new(origin, 0.0), &layout, pen.color(t.text));
                if let Some(rest) = app.ghost() {
                    let r = Rect::new(origin + at(text.len()), 0.0, WIDTH - MARGIN, BAR);
                    pen.text(rest, Font::Query, r, t.faint);
                }
            }
            if caret {
                let c = origin + at(app.field.caret());
                pen.round(
                    Rect::from_xywh(c, BAR / 2.0 - 14.0, 2.0, 28.0),
                    1.0,
                    t.accent,
                );
            }
        });
        Ok(())
    }

    fn list(&self, pen: &Pen, t: &Theme, app: &App) -> Result<()> {
        let view = Rect::from_xywh(0.0, BAR, WIDTH, app.list_height());
        let home = std::env::home_dir();
        let days = Days::now();
        let mut result = Ok(());
        pen.s.with_clip(&view, || {
            for (i, top, h) in app.layout() {
                let y = BAR + top - app.scroll;
                if y + h < view.top || y > view.bottom {
                    continue;
                }
                let r = Rect::from_xywh(PAD, y, WIDTH - 2.0 * PAD, h);
                let on = i == app.selected;
                // El texto sobre la fila elegida es siempre blanco.
                let (main, second) = if on {
                    (ColorF::WHITE, gray(1.0, 0.82))
                } else {
                    (t.text, t.secondary)
                };
                if matches!(app.rows[i], Row::Entry(_) | Row::Sum(_)) {
                    if on {
                        pen.round(r, 10.0, t.accent);
                    } else if app.hover == Some(i) {
                        pen.round(r, 10.0, t.hover);
                    }
                }
                match &app.rows[i] {
                    Row::Header(title) => {
                        let r = Rect::new(MARGIN, y + 6.0, WIDTH - MARGIN, r.bottom);
                        pen.text(title, Font::Header, r, t.secondary);
                    }
                    Row::Note(n) => pen.text(n, Font::Note, r, t.secondary),
                    Row::Sum(v) => {
                        let icon = Rect::from_xywh(MARGIN - 2.0, y + h / 2.0 - 15.0, 30.0, 30.0);
                        let r2 = pen.gradient(icon, 7.0, rgb(0xFFB340), rgb(0xFF8A00));
                        result = std::mem::replace(&mut result, Ok(())).and(r2);
                        pen.text(CALCULATOR, Font::BigGlyph, icon, ColorF::WHITE);
                        let r = Rect::new(TEXT_X + 4.0, r.top, r.right - 12.0, r.bottom);
                        pen.text(v, Font::Query, r, main);
                    }
                    Row::Entry(e) => {
                        let line = Line {
                            r,
                            main,
                            second,
                            compact: app.compact(),
                            home: home.as_deref(),
                            days: &days,
                            lang: app.lang,
                            at_home: app.place.is_none(),
                        };
                        let icon = self.icons.get(&e.path);
                        let bitmap = icon.and_then(|i| i.as_ref()?.bitmap.as_ref());
                        let r2 = entry(pen, e, &line, bitmap);
                        result = std::mem::replace(&mut result, Ok(())).and(r2);
                    }
                }
            }
        });
        let hidden = app.max_scroll();
        if hidden > 0.0 {
            let track = view.height() - 16.0;
            let thumb = (track * view.height() / (view.height() + hidden)).max(28.0);
            let y = view.top + 8.0 + (track - thumb) * app.scroll / hidden;
            pen.round(Rect::from_xywh(WIDTH - 6.0, y, 3.0, thumb), 1.5, t.faint);
        }
        result
    }

    fn foot(&self, pen: &Pen, t: &Theme, app: &App, top: f32) {
        pen.s
            .fill_rect(&Rect::from_xywh(0.0, top, WIDTH, 1.0), pen.color(t.line));
        let mut x = WIDTH - MARGIN + 4.0;
        let mut hint = |keys: &[&str], what: &str| {
            x -= pen.f.width(what, Font::Small);
            pen.text(
                what,
                Font::Small,
                Rect::new(x, top, x + 400.0, top + FOOT),
                t.secondary,
            );
            x -= 6.0;
            for k in keys.iter().rev() {
                let w = (pen.f.width(k, Font::Small) + 10.0).max(20.0);
                x -= w;
                let r = Rect::from_xywh(x, top + FOOT / 2.0 - 10.0, w, 20.0);
                pen.round(r, 5.0, t.chip);
                if *k == ENTER_KEY {
                    pen.text(k, Font::Glyph, r, t.secondary);
                } else {
                    let r = Rect::from_xywh(x + 5.0, r.top, w, 20.0);
                    pen.text(k, Font::Small, r, t.secondary);
                }
                x -= 4.0;
            }
            x -= 12.0;
        };
        match app.rows.get(app.selected) {
            Some(Row::Entry(e)) => {
                if e.kind != Kind::Setting {
                    hint(&["Ctrl", ENTER_KEY], app.lang.show_in_folder());
                }
                let open = if e.is_folder() {
                    app.lang.enter()
                } else {
                    app.lang.open()
                };
                hint(&[ENTER_KEY], open);
            }
            Some(Row::Sum(_)) => hint(&[ENTER_KEY], app.lang.copy_result()),
            _ => {}
        }
        let searching = app.place.is_some() || !app.field.text().trim().is_empty();
        if searching && app.count() > 0 {
            let r = Rect::new(MARGIN, top, x, top + FOOT);
            pen.text(&app.lang.total(app.count()), Font::Small, r, t.secondary);
        }
    }
}

/// Ancho máximo del nombre de la carpeta junto al texto.
const CHIP: f32 = 200.0;

/// Días con los que se comparan las fechas.
struct Days {
    today: Option<Local>,
    yesterday: Option<Local>,
}

impl Days {
    fn now() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as u32);
        Days {
            today: local_time(now),
            yesterday: local_time(now.saturating_sub(86_400)),
        }
    }

    fn show(&self, lang: Lang, unix: u32) -> Option<String> {
        if unix == 0 {
            return None;
        }
        Some(lang.date(local_time(unix)?, self.today?, self.yesterday?))
    }
}

struct Line<'a> {
    r: Rect,
    main: ColorF,
    second: ColorF,
    compact: bool,
    home: Option<&'a std::path::Path>,
    days: &'a Days,
    lang: Lang,
    at_home: bool,
}

fn entry(pen: &Pen, e: &Entry, l: &Line, bitmap: Option<&Bitmap>) -> Result<()> {
    let (y, h) = (l.r.top, l.r.height());
    let side = if l.compact { 22.0 } else { 32.0 };
    // Centrado en la misma columna en las dos vistas.
    let icon = Rect::from_xywh(MARGIN + 14.0 - side / 2.0, y + (h - side) / 2.0, side, side);
    draw_icon(pen, e, icon, bitmap)?;

    let (left, right) = (TEXT_X + 4.0, l.r.right - 12.0);
    let date = l.days.show(l.lang, e.modified).unwrap_or_default();
    let size = e.size.map(|s| l.lang.size(s)).unwrap_or_default();
    if l.compact {
        if l.at_home {
            pen.text(
                &e.name,
                Font::Name,
                Rect::new(left, y, right, y + h),
                l.main,
            );
            return Ok(());
        }
        pen.text(
            &size,
            Font::Right,
            Rect::new(right - 80.0, y, right, y + h),
            l.second,
        );
        pen.text(
            &date,
            Font::Right,
            Rect::new(right - 220.0, y, right - 90.0, y + h),
            l.second,
        );
        let r = Rect::new(left, y, right - 226.0, y + h);
        pen.text(&e.name, Font::Name, r, l.main);
    } else {
        let edge = right - 130.0;
        let place = match e.kind {
            Kind::Setting => l.lang.setting().into(),
            Kind::App if !e.is_file() => l.lang.application().into(),
            _ => location(&e.path, l.home),
        };
        pen.text(
            &e.name,
            Font::Name,
            Rect::new(left, y + 5.0, edge, y + 25.0),
            l.main,
        );
        let mut top = y + 24.0;
        if let Some(f) = &e.fragment {
            let r = Rect::new(left, top, edge, top + 17.0);
            pen.text(f, Font::Small, r, l.main);
            top += 18.0;
        }
        pen.text(
            &place,
            Font::Small,
            Rect::new(left, top, edge, top + 17.0),
            l.second,
        );
        pen.text(
            &date,
            Font::Right,
            Rect::new(edge, y + 5.0, right, y + 25.0),
            l.second,
        );
        pen.text(
            &size,
            Font::Right,
            Rect::new(edge, y + 24.0, right, y + 41.0),
            l.second,
        );
    }
    Ok(())
}

// Símbolos de Segoe Fluent Icons, iguales en Segoe MDL2 Assets (Windows 10).
const SEARCH: &str = "\u{E721}";
const ENTER_KEY: &str = "\u{E751}";
const CALCULATOR: &str = "\u{E8EF}";

/// Dibuja el icono de un archivo en el cuadrado `r`.
fn draw_icon(pen: &Pen, e: &Entry, r: Rect, bitmap: Option<&Bitmap>) -> Result<()> {
    if let Some(b) = bitmap {
        pen.s.draw_bitmap(b, &r, 1.0);
        return Ok(());
    }
    match e.kind {
        Kind::Folder => folder(pen, r, e.known),
        Kind::Drive => drive(pen, r),
        Kind::Image => tile(pen, r, 0x5AC8FA, 0x2F7CF6, "\u{E8B9}"),
        Kind::Audio => tile(pen, r, 0xFF6482, 0xFA2D55, "\u{E8D6}"),
        Kind::Video => tile(pen, r, 0xBF7BF2, 0x8944D8, "\u{E714}"),
        Kind::App => tile(pen, r, 0xC7C7CC, 0x8E8E93, "\u{E7B8}"),
        Kind::Setting => tile(pen, r, 0xA2A2A8, 0x6C6C72, "\u{E713}"),
        Kind::Document | Kind::Code | Kind::Archive | Kind::Other => {
            page(pen, r, e);
            Ok(())
        }
    }
}

fn tile(pen: &Pen, r: Rect, top: u32, bottom: u32, glyph: &str) -> Result<()> {
    let body = part(r, 0.04, 0.04, 0.92, 0.92);
    pen.gradient(body, r.width() * 0.22, rgb(top), rgb(bottom))?;
    let f = if r.width() < 28.0 {
        Font::Glyph
    } else {
        Font::BigGlyph
    };
    pen.text(glyph, f, body, ColorF::WHITE);
    Ok(())
}

fn folder(pen: &Pen, r: Rect, known: Option<Known>) -> Result<()> {
    let k = r.width() * 0.09;
    // Pestaña y parte trasera, más oscuras, y delante la tapa.
    pen.round(part(r, 0.03, 0.12, 0.44, 0.30), k, rgb(0x2F93E0));
    pen.round(part(r, 0.03, 0.20, 0.94, 0.60), k, rgb(0x2F93E0));
    let front = part(r, 0.03, 0.29, 0.94, 0.58);
    pen.gradient(front, k, rgb(0x7CCBFB), rgb(0x46A8F2))?;
    let glyph = match known {
        None => return Ok(()),
        Some(Known::Home) => "\u{E80F}",
        Some(Known::Desktop) => "\u{E7F4}",
        Some(Known::Documents) => "\u{E8A5}",
        Some(Known::Downloads) => "\u{E896}",
        Some(Known::Music) => "\u{E8D6}",
        Some(Known::Pictures) => "\u{E8B9}",
        Some(Known::Videos) => "\u{E714}",
    };
    let f = if r.width() < 28.0 {
        Font::TinyGlyph
    } else {
        Font::Glyph
    };
    pen.text(glyph, f, front, rgb(0x1D6FB8));
    Ok(())
}

fn drive(pen: &Pen, r: Rect) -> Result<()> {
    let body = part(r, 0.06, 0.24, 0.88, 0.54);
    pen.gradient(body, r.width() * 0.12, rgb(0xE9E9EC), rgb(0xA9A9B0))?;
    let slot = part(r, 0.06, 0.58, 0.88, 0.20);
    pen.round(slot, r.width() * 0.10, rgb(0x8A8A92));
    let light = Vector2::new(r.left + r.width() * 0.80, r.top + r.height() * 0.68);
    let dot = Ellipse::circle(light, r.width() * 0.035);
    pen.s.fill_ellipse(&dot, pen.color(rgb(0x34D158)));
    Ok(())
}

fn page(pen: &Pen, r: Rect, e: &Entry) {
    let sheet = part(r, 0.14, 0.03, 0.72, 0.94);
    let k = r.width() * 0.07;
    pen.round(sheet, k, gray(1.0, 1.0));
    let edge = RoundedRect::uniform(sheet, k);
    pen.s
        .draw_rounded_rect(&edge, pen.color(gray(0.0, 0.22)), 0.7);
    for i in 0..3 {
        let w = [0.34, 0.46, 0.40][i];
        let line = part(r, 0.27, 0.20 + 0.11 * i as f32, w, 0.035);
        pen.s.fill_rect(&line, pen.color(gray(0.0, 0.18)));
    }
    let Some(ext) = e.badge() else { return };
    let ink = match (e.kind, ext.as_str()) {
        (_, "PDF") => 0xE5352B,
        (_, "DOC" | "DOCX" | "ODT" | "RTF") => 0x2B6CD4,
        (_, "XLS" | "XLSX" | "CSV" | "ODS") => 0x1E8E4E,
        (_, "PPT" | "PPTX" | "ODP") => 0xD9572B,
        (Kind::Code, _) => 0x7A48C9,
        (Kind::Archive, _) => 0x9A7430,
        _ => 0x6B6B70,
    };
    // En los iconos pequeños la extensión no se leería.
    if r.width() < 28.0 {
        pen.round(part(r, 0.24, 0.62, 0.52, 0.20), 1.0, rgb(ink));
    } else {
        pen.text(&ext, Font::Badge, part(r, 0.10, 0.58, 0.80, 0.32), rgb(ink));
    }
}
