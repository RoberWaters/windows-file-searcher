//! The user's part, without administrator rights: questions, startup at sign-in
//! and personal files.

use crate::machine::{self, UNINSTALLER, folder, remove_file, remove_folder};
use crate::text::Text;
use buscador_win::desktop::Window;
use buscador_win::dialog::Dialog;
use buscador_win::security::Token;
use buscador_win::{process, setup};
use std::error::Error;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

type Res<T> = Result<T, Box<dyn Error>>;

const TITLE: &str = "Buscador";
/// The user did not grant administrator permission.
const CANCELLED: i32 = 1223;

/// Answers for running without asking.
#[derive(Clone, Copy, Default)]
pub struct Options {
    pub quiet: bool,
    /// On uninstall, also delete settings, history and saved text.
    pub forget: bool,
}

pub fn install(o: Options, t: &Text) -> Res<()> {
    let update = folder()?.join(setup::WINDOW).exists();
    let link = setup::startup_link()?;
    // When updating, what was chosen is respected.
    let mut start = !update || link.exists();
    if !o.quiet {
        let ask = Dialog {
            title: TITLE,
            heading: if update { t.update } else { t.install },
            text: t.install_text,
            accept: if update { t.do_update } else { t.do_install },
            cancel: Some(t.cancel),
            check: Some((t.start, start)),
            ..Default::default()
        };
        match ask.ask()? {
            Some(checked) => start = checked,
            None => return Ok(()),
        }
    }
    let sid = Token::current()?.sid()?;
    let me = std::env::current_exe()?;
    let args = [crate::MACHINE_INSTALL, &sid, quiet(o)];
    if !working(o, t.installing, || elevated(&me, &args))? {
        return Ok(());
    }

    let window = folder()?.join(setup::WINDOW);
    // A copy opened from another folder would keep the installed one from opening.
    close_window();
    setup::set_startup(start, &window)?;
    if !o.quiet {
        Dialog {
            title: TITLE,
            heading: t.installed,
            text: t.installed_text,
            accept: t.open,
            ..Default::default()
        }
        .ask()?;
    }
    open_as_user(&window)
}

/// It runs from the installed folder, which has to be deleted: it carries on from a
/// copy.
pub fn uninstall_from_copy(o: Options) -> Res<()> {
    let dir = std::env::temp_dir().join(format!("buscador-uninstall-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let copy = dir.join(UNINSTALLER);
    std::fs::copy(std::env::current_exe()?, &copy)?;
    let mut c = Command::new(copy);
    c.arg(crate::COPY).current_dir(&dir);
    c.args(o.quiet.then_some(crate::QUIET));
    c.args(o.forget.then_some(crate::FORGET));
    c.spawn()?;
    Ok(())
}

pub fn uninstall(o: Options, t: &Text) -> Res<()> {
    let result = uninstall_here(o, t);
    // The temporary copy deletes itself.
    let me = std::env::current_exe()?;
    let own = me.parent().filter(|d| d.starts_with(std::env::temp_dir()));
    if let Some(dir) = own {
        let _ = std::env::set_current_dir(setup::system_dir()?);
        remove_folder(dir)?;
    }
    result
}

fn uninstall_here(o: Options, t: &Text) -> Res<()> {
    let mut forget = o.forget;
    if !o.quiet {
        let ask = Dialog {
            title: TITLE,
            heading: t.uninstall,
            text: t.uninstall_text,
            accept: t.do_uninstall,
            cancel: Some(t.cancel),
            check: Some((t.forget, forget)),
            ..Default::default()
        };
        match ask.ask()? {
            Some(checked) => forget = checked,
            None => return Ok(()),
        }
    }
    let dir = folder()?;
    // Elevate the installed program, which only an administrator can change, not
    // the temporary copy.
    let done = working(o, t.uninstalling, || {
        let done = elevated(
            &dir.join(UNINSTALLER),
            &[crate::MACHINE_UNINSTALL, quiet(o)],
        )?;
        let limit = Instant::now() + Duration::from_secs(20);
        while done && dir.exists() && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(done)
    })?;
    if !done {
        return Ok(());
    }
    close_window();
    setup::set_startup(false, Path::new(""))?;
    if forget {
        forget_user(&setup::local_data()?.join(setup::NAME))?;
    }
    if dir.exists() {
        return Err(format!("{} {}", t.left_over, dir.display()).into());
    }
    if !o.quiet {
        Dialog {
            title: TITLE,
            heading: t.uninstalled,
            text: if forget { t.gone_text } else { t.kept_text },
            accept: t.close,
            ..Default::default()
        }
        .ask()?;
    }
    Ok(())
}

/// Deletes what the program stores for this user, and nothing else.
fn forget_user(dir: &Path) -> Res<()> {
    remove_folder(&dir.join("content"))?;
    for file in ["usage.txt", "settings.txt"] {
        remove_file(&dir.join(file))?;
    }
    // Fails if the user has saved something there, and then it stays.
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

/// Works while showing progress.
fn working(
    o: Options,
    heading: &str,
    work: impl FnOnce() -> Result<bool, String> + Send,
) -> Res<bool> {
    let result = if o.quiet {
        work()
    } else {
        Dialog {
            title: TITLE,
            heading,
            accept: "…",
            ..Default::default()
        }
        .during(work)
        .map_err(|_| "internal error")?
    };
    Ok(result?)
}

/// So that the other process does not ask or notify either.
fn quiet(o: Options) -> &'static str {
    if o.quiet { crate::QUIET } else { "" }
}

/// Runs a program as administrator. Returns whether permission was granted.
fn elevated(program: &Path, args: &[&str]) -> Result<bool, String> {
    match process::run_elevated(program, args) {
        Ok(0) => Ok(true),
        // The other process has already explained the reason.
        Ok(_) => Err(String::new()),
        Err(e) if e.raw_os_error() == Some(CANCELLED) => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

fn close_window() {
    let limit = Instant::now() + Duration::from_secs(5);
    while let Some(w) = Window::find(setup::WINDOW_TITLE) {
        if Instant::now() > limit {
            break;
        }
        w.close();
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Explorer opens it, and never does so as administrator, even if the installer
/// ran that way.
fn open_as_user(program: &Path) -> Res<()> {
    let windows = setup::system_dir()?;
    let windows = windows.parent().ok_or("the Windows folder is missing")?;
    Command::new(windows.join("explorer.exe"))
        .arg(program)
        .spawn()?;
    Ok(())
}

/// Shows an error, unless the other process has already shown it.
pub fn explain(e: &dyn Error, t: &Text) {
    let text = e.to_string();
    if !text.is_empty() {
        let _ = Dialog {
            title: TITLE,
            heading: t.failed,
            text: &text,
            accept: t.close,
            error: true,
            ..Default::default()
        }
        .ask();
    }
}

pub use machine::Program;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_only_its_own_files() {
        let dir = std::env::temp_dir().join(format!("buscador-forget-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(r"content\v1")).unwrap();
        for f in ["usage.txt", "settings.txt", "mine.txt"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        forget_user(&dir).unwrap();
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|f| f.unwrap().file_name())
            .collect();
        assert_eq!(left, ["mine.txt"]);
        std::fs::remove_file(dir.join("mine.txt")).unwrap();
        forget_user(&dir).unwrap();
        assert!(!dir.exists());
        forget_user(&dir).unwrap();
    }
}
