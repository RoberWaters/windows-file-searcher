//! Captures without showing anything on screen, and measurements of the real window.

use crate::app::{App, BAR, Content, DOWN, ENTER, Glance, Service, WIDTH};
use crate::config::Config;
use crate::files::{Entry, Kind};
use crate::lang::Lang;
use crate::panel::Panel;
use crate::view::{Look, View};
use crate::window::{Ui, create};
use buscador_core::Query;
use buscador_core::index::flags::DIR;
use buscador_core::protocol::Item;
use buscador_win::desktop::Key;
use buscador_win::process;
use buscador_win::shell::{Known, Shell};
use std::cell::RefCell;
use std::fmt::Write as _;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_canvas::{ColorF, GpuDevice, GradientStop, Matrix3x2, Rect, Vector2};
use windows_core::Result;

const SCALE: f32 = 2.0;
const EDGE: f32 = 24.0;

/// Draws sample scenes into BMP files.
pub fn pictures(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    // Without COM, the PDF reader of Windows hangs when the process ends.
    let _com = Shell::new()?;
    let device = GpuDevice::new_or_warp()?;
    let size = |v: f32| ((v + 2.0 * EDGE) * SCALE) as u32;
    let mut view = View::new();
    for (name, app, settings) in scenes() {
        // Every scene counts its previews from zero.
        view.device_lost();
        let height = settings
            .as_ref()
            .map_or_else(|| app.height(), |p| BAR + p.height());
        let target = device.create_render_target(size(WIDTH), size(height))?;
        for dark in [true, false] {
            let look = Look {
                dark,
                blurred: false,
                caret: true,
                gear: false,
            };
            let panel = target_panel(&device, &mut view, &app, settings.as_ref(), &look)?;
            target.draw(|s| {
                let (a, b) = if dark {
                    (0x2B3A67, 0x7B4B94)
                } else {
                    (0x9AD0EC, 0xF6C6B6)
                };
                let c = |v: u32| ColorF::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8);
                let all = Rect::from_xywh(0.0, 0.0, target.width() as f32, target.height() as f32);
                let stops = [GradientStop::new(0.0, c(a)), GradientStop::new(1.0, c(b))];
                let g = s.create_linear_gradient(
                    Vector2::new(0.0, 0.0),
                    Vector2::new(all.right, all.bottom),
                    &stops,
                )?;
                s.fill_rect(&all, &g);
                let (w, h) = ((WIDTH * SCALE) as u32, (App::MAX_HEIGHT * SCALE) as u32);
                let b = s.create_bitmap(&panel, w, h)?;
                let at = EDGE * SCALE;
                s.draw_bitmap(&b, &Rect::from_xywh(at, at, w as f32, h as f32), 1.0);
                Ok(())
            })?;
            let file = format!("{name}-{}.bmp", if dark { "dark" } else { "light" });
            let pixels = target.read_pixels()?;
            std::fs::write(
                dir.join(file),
                bmp(target.width(), target.height(), &pixels),
            )?;
        }
    }
    Ok(())
}

fn target_panel(
    device: &GpuDevice,
    view: &mut View,
    app: &App,
    settings: Option<&Panel>,
    look: &Look,
) -> Result<Vec<u8>> {
    let (w, h) = ((WIDTH * SCALE) as u32, (App::MAX_HEIGHT * SCALE) as u32);
    let t = device.create_render_target(w, h)?;
    t.draw(|s| {
        s.set_transform(&Matrix3x2::scale(SCALE, SCALE));
        view.draw(s, app, settings, look)
    })?;
    t.read_pixels()
}

fn bmp(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
    let mut b = b"BM".to_vec();
    for v in [54 + bgra.len() as u32, 0, 54, 40, w, h.wrapping_neg()] {
        b.extend(v.to_le_bytes());
    }
    b.extend([1, 0, 32, 0]);
    b.extend([0; 24]);
    b.extend(bgra);
    b
}

/// What the code of the example shows in its preview.
const CODE: &str = r#"//! Totals of an invoice.

use crate::money::Money;

pub struct Line {
    pub concept: String,
    pub amount: u32,
    pub price: Money,
}

/// The sum of the lines, before taxes.
pub fn subtotal(lines: &[Line]) -> Money {
    lines.iter().map(|l| l.price * l.amount).sum()
}

pub fn total(lines: &[Line], tax: f64) -> Money {
    let base = subtotal(lines);
    base + base * tax
}

pub fn overdue(due: Date, today: Date) -> bool {
    today > due
}
"#;

/// An invented invoice of one page, to show its preview.
fn sample_pdf() -> Vec<u8> {
    let mut page = String::from("0.15 0.35 0.75 rg 50 770 495 4 re f 0.1 g\n");
    let mut text = |font: &str, size: u32, x: u32, y: u32, t: &str| {
        let _ = writeln!(page, "BT /{font} {size} Tf {x} {y} Td ({t}) Tj ET");
    };
    text("B", 30, 50, 715, "Invoice");
    text("R", 13, 50, 690, "No. 2026-101    15 January 2026");
    text("B", 13, 50, 645, "Harbour Design Studio");
    text("R", 13, 50, 627, "12 Harbour Street, Bristol");
    text("B", 13, 330, 645, "Bill to");
    text("R", 13, 330, 627, "Northwind Traders");
    let rows = [
        ("Concept", "Hours", "Amount"),
        ("Brand guidelines", "18", "1,080.00"),
        ("Website design", "42", "2,520.00"),
        ("Icon set", "9", "540.00"),
        ("Photo retouching", "6", "360.00"),
        ("Print files", "4", "240.00"),
    ];
    for (i, (what, hours, amount)) in rows.iter().enumerate() {
        let font = if i == 0 { "B" } else { "R" };
        let y = 570 - 32 * i as u32;
        text(font, 13, 50, y, what);
        text(font, 13, 330, y, hours);
        text(font, 13, 465, y, amount);
    }
    text("B", 16, 330, 350, "Total");
    text("B", 16, 455, 350, "4,740.00");
    text("R", 12, 50, 290, "Payment within 30 days. Thank you!");
    for i in 0..6 {
        let _ = writeln!(page, "0.85 g 50 {} 495 1 re f", 558 - 32 * i);
    }
    let font = |name: &str| format!("<</Type/Font/Subtype/Type1/BaseFont/{name}>>");
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Contents 4 0 R\
         /Resources<</Font<</R 5 0 R/B 6 0 R>>>>>>"
            .to_owned(),
        format!("<</Length {}>>stream\n{page}endstream", page.len()),
        font("Helvetica"),
        font("Helvetica-Bold"),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut table = String::from("0000000000 65535 f \n");
    for (i, o) in objects.iter().enumerate() {
        let _ = writeln!(table, "{:010} 00000 n ", pdf.len());
        let _ = writeln!(pdf, "{} 0 obj{o}endobj", i + 1);
    }
    let (at, n) = (pdf.len(), objects.len() + 1);
    let _ = write!(
        pdf,
        "xref\n0 {n}\n{table}trailer<</Size {n}/Root 1 0 R>>\nstartxref\n{at}\n%%EOF"
    );
    pdf.into_bytes()
}

fn scenes() -> Vec<(&'static str, App, Option<Panel>)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    let home = std::env::home_dir().unwrap_or_default();
    let home = home.to_string_lossy();
    let item = |path: &str, dir: bool, size: u64, days: u32| Item {
        score: 5 << 24,
        flags: if dir { DIR } else { 0 },
        size,
        mtime: now - days * 86_400,
        path: format!(r"{home}\{path}").into_bytes(),
    };
    let found = [
        item(r"Documents\Work\Invoice January.pdf", false, 184_320, 0),
        item(r"Documents\Invoices", true, 0, 1),
        item(
            r"Documents\Work\Clients\Invoice 2026-118.docx",
            false,
            48_100,
            6,
        ),
        item(r"Pictures\invoice-scan.jpg", false, 3_400_000, 40),
        item(
            r"Documents\Invoices\Invoices summary.xlsx",
            false,
            91_000,
            12,
        ),
        item(r"Projects\shop\src\invoice.rs", false, 7_300, 3),
        item(r"Projects\shop\src\invoice_test.rs", false, 2_100, 3),
        item(r"Downloads\invoices-2025.zip", false, 18_000_000, 300),
        item(
            r"Videos\How to write an invoice.mp4",
            false,
            412_000_000,
            90,
        ),
        item(r"Music\Final invoice.mp3", false, 5_200_000, 700),
    ];
    let photos = [
        item(r"Pictures\Lisbon\Tram 28.jpg", false, 6_100_000, 2),
        item(r"Pictures\Lisbon\Belém tower.jpg", false, 5_400_000, 2),
        item(r"Pictures\Lisbon\Alfama at night.png", false, 9_800_000, 3),
        item(r"Pictures\Wallpapers\Dunes.jpg", false, 3_200_000, 19),
        item(r"Pictures\invoice-scan.jpg", false, 3_400_000, 40),
    ];
    let search = |text: &str, items: &[Item], total| {
        let mut a = App::new(Lang::En);
        let actions = a.insert(text);
        if let [crate::app::Action::Search { id, .. }] = &actions[..] {
            a.set_results(*id, total, items);
        }
        a
    };
    let folder = |n: &str, k| Entry::folder(n.into(), Path::new(r"C:\").join(n), k);
    let mut start = App::new(Lang::En);
    start.set_home(
        vec![
            folder("Home", Some(Known::Home)),
            folder("Desktop", Some(Known::Desktop)),
            folder("Downloads", Some(Known::Downloads)),
            folder("Documents", Some(Known::Documents)),
            folder("Pictures", Some(Known::Pictures)),
            folder("Music", Some(Known::Music)),
            folder("Videos", Some(Known::Videos)),
            folder("Projects", None),
        ],
        vec![Entry {
            kind: Kind::Drive,
            ..folder("Windows (C:)", None)
        }],
    );
    let mut inside = search("invoices", &found[1..2], 1);
    let actions = inside.key(Key {
        code: ENTER,
        ..Key::default()
    });
    if let [crate::app::Action::List { id, .. }] = &actions[..] {
        let list = found.iter().map(Entry::from_item).collect();
        inside.set_listing(*id, Some(list));
    }
    inside.key(Key {
        code: DOWN,
        ..Key::default()
    });
    let mut offline = search("report", &[], 0);
    offline.set_service(Service::Offline);
    let mut programs = App::new(Lang::En);
    let app = |n: &str| Entry::app(n.into(), format!(r"shell:AppsFolder\{n}").into());
    programs
        .catalog
        .set_apps(vec![app("Paint"), app("Snipping Tool")]);
    let actions = programs.insert("pai");
    if let [crate::app::Action::Search { id, .. }] = &actions[..] {
        programs.set_results(*id, 0, &[]);
    }
    let mut content = App::new(Lang::En);
    content.content = Content::Ready;
    let actions = content.insert("rental contract");
    if let [crate::app::Action::Search { id, .. }] = &actions[..] {
        let file = |path: &str, text: &str| {
            let path = Path::new(&*home).join(path);
            Entry::inside(path, 84_000, now - 86_400 * 5, text.into())
        };
        let list = vec![
            file(
                r"Documents\Home\Flat 2026.pdf",
                "…sign this rental contract for the flat at 12 Harbour Street, starting on 1 March…",
            ),
            file(
                r"Downloads\Notes.docx",
                "Call to renew the rental contract before June",
            ),
        ];
        content.set_inside(*id, 2, list);
        let named = item(r"Documents\Home\Rental contract.docx", false, 52_000, 5);
        content.set_results(*id, 1, &[named]);
    }
    let preview = |row, glance| {
        let mut a = search("invoice", &found, 1_284);
        if let [crate::app::Action::Preview { id, .. }] = &a.click(row)[..] {
            a.set_preview(*id, glance);
        }
        a
    };
    let page = buscador_win::preview::pdf_page(&sample_pdf(), 0, 780)
        .map(|(page, _)| Glance::Picture(page, 3))
        .unwrap_or(Glance::Nothing);
    let config = Config {
        content: true,
        folders: vec![r"D:\University".into()],
        language: Some(Lang::En),
        ..Config::default()
    };
    let mut lower = Panel::new(config.clone(), true);
    lower.scroll_by(f32::MAX);
    let mut all: Vec<_> = vec![
        ("home", start),
        ("preview-text", preview(7, Glance::Text(CODE.into()))),
        ("preview-pdf", preview(1, page)),
        ("preview-none", preview(2, Glance::Nothing)),
        ("content", content),
        ("programs", programs),
        ("filter-error", search("invoice size:>1x", &[], 0)),
        (
            "filters",
            search("type:image size:>3mb in:pictures", &photos, 5),
        ),
        ("results", search("invoice", &found, 1_284)),
        ("folder", inside),
        ("calculator", search("(1250+380)*1.16", &[], 0)),
        ("no-service", offline),
        ("empty", search("zzzzqqq", &[], 0)),
    ]
    .into_iter()
    .map(|(n, a)| (n, a, None))
    .collect();
    let spanish = Config {
        language: Some(Lang::Es),
        ..Config::default()
    };
    let panel = |c| Some(Panel::new(c, true));
    all.push(("settings", App::new(Lang::En), panel(config)));
    all.push(("settings-end", App::new(Lang::En), Some(lower)));
    all.push(("settings-es", App::new(Lang::Es), panel(spanish)));
    all
}

/// Types into the real window, while hidden, and measures until each result is
/// drawn. Then it measures how long the window takes to appear.
pub fn measure(file: &Path) -> Result<()> {
    let ui: Rc<RefCell<Option<Ui>>> = Rc::default();
    let window = create(&ui)?;
    let started = Instant::now();
    let mut u = Ui::new(&window)?;
    let mut out = String::new();
    let _ = writeln!(out, "first window ready in {:.1?}", started.elapsed());

    let (mut echo, mut full, mut slow) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..6 {
        for word in [
            "factura",
            "windows",
            "config.json",
            "informe 2024",
            "readme.md",
            "chrome",
        ] {
            for c in word.encode_utf16() {
                let t = Instant::now();
                u.char(c);
                echo.push(t.elapsed());
                // `news` draws on receiving the answer to this letter.
                while u.app.waiting() && t.elapsed() < Duration::from_secs(2) {
                    u.news();
                    std::thread::yield_now();
                }
                full.push(t.elapsed());
                slow.push((t.elapsed(), u.micros, u.app.field.text().to_owned()));
                // The pace of someone who types very fast.
                std::thread::sleep(Duration::from_millis(50).saturating_sub(t.elapsed()));
            }
            u.hide();
        }
    }
    line(&mut out, "key press to seeing the letter", &mut echo);
    line(&mut out, "key press to seeing the results", &mut full);

    slow.sort_by_key(|s| std::cmp::Reverse(s.0));
    for (all, search, text) in slow.iter().take(8) {
        let _ = writeln!(
            out,
            "    {all:.1?}, search {:.1} ms: \"{text}\"",
            *search as f64 / 1e3
        );
    }

    // How much of the above goes into searching programs and settings.
    let mut programs = Vec::new();
    for _ in 0..50 {
        for text in ["f", "co", "chrome", "informe 2024"] {
            let t = Instant::now();
            let n = u.app.catalog.search(|| Query::new(text), 100).len();
            std::hint::black_box(n);
            programs.push(t.elapsed());
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    line(&mut out, "of which, searching programs", &mut programs);

    let mut shown = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        u.show(false);
        shown.push(t.elapsed());
        let until = Instant::now() + Duration::from_millis(120);
        while Instant::now() < until {
            windows_window::pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        u.hide();
        std::thread::sleep(Duration::from_millis(60));
    }
    line(&mut out, "showing the window", &mut shown);

    let before = process::cpu_time();
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        windows_window::pump();
        std::thread::sleep(Duration::from_millis(100));
    }
    let used = (process::cpu_time() - before).as_secs_f64() * 10.0;
    let _ = writeln!(out, "CPU while hidden: {used:.2} % of one core");
    if let Some((set, private)) = process::memory() {
        let _ = writeln!(
            out,
            "memory: {} MB in use, {} MB private",
            set >> 20,
            private >> 20
        );
    }
    std::fs::write(file, out)?;
    Ok(())
}

fn line(out: &mut String, what: &str, v: &mut [Duration]) {
    v.sort();
    let at = |p: usize| v[(v.len() * p / 100).min(v.len() - 1)].as_secs_f64() * 1e3;
    let _ = writeln!(
        out,
        "{what}: p50 {:.2}  p99 {:.2}  max {:.2} ms ({} samples)",
        at(50),
        at(99),
        at(100),
        v.len()
    );
}
