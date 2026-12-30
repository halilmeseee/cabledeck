//! `cabledeck-host setup [--remove]`: the .desktop file that lets this program use KWin's screen-cast
//! protocol, and a check of the input permissions.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use super::{input, kwin};

const FILE: &str = "applications/com.halil.cabledeck.host.desktop";

fn path() -> Option<PathBuf> {
    super::xdg_path("XDG_DATA_HOME", ".local/share", FILE)
}

/// An argument of a .desktop `Exec` line.
fn quoted(arg: &str) -> String {
    let mut out = String::from('"');
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => out.extend(['\\', '\\', c]),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out + "\""
}

fn entry(exe: &Path) -> String {
    let exe = exe.to_string_lossy();
    let exec = if exe.contains(|c: char| !c.is_ascii_alphanumeric() && !"/._-+".contains(c)) { quoted(&exe) } else { exe.into_owned() };
    format!(
        "[Desktop Entry]\nType=Application\nName=CableDeck Host\nComment=Android tablet as a USB display\nExec={exec}\n\
         Terminal=true\nNoDisplay=true\nX-KDE-Wayland-Interfaces={}\n",
        kwin::INTERFACE
    )
}

fn install(file: &Path) -> Result<()> {
    let exe = std::env::current_exe()?;
    fs::create_dir_all(file.parent().context("dizin")?)?;
    fs::write(file, entry(&exe)).with_context(|| file.display().to_string())?;
    refresh();
    println!("Yazıldı: {}", file.display());
    println!("KWin ekran yakalama izni: {}", exe.display());
    Ok(())
}

/// KDE reads .desktop files through a cache.
fn refresh() {
    let _ = Command::new("kbuildsycoca6").output();
}

pub fn main(args: Vec<String>) -> i32 {
    let Some(file) = path() else {
        eprintln!("HOME tanımlı değil");
        return 1;
    };
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => {}
        ["--remove"] => {
            match fs::remove_file(&file) {
                Ok(()) => println!("Silindi: {}", file.display()),
                Err(e) => println!("{}: {e}", file.display()),
            }
            refresh();
            return 0;
        }
        _ => {
            eprintln!("KULLANIM: cabledeck-host setup [--remove]");
            return 2;
        }
    }
    let mut ok = true;
    if kwin::is_kwin() {
        if let Err(e) = install(&file) {
            eprintln!("KWin izni yazılamadı: {e:#}");
            ok = false;
        } else if kwin::authorized() {
            println!("KWin: sanal ekran kullanılabilir");
        } else {
            println!("KWin izni henüz görmedi; oturumu kapatıp açın ve 'cabledeck-host diag' ile denetleyin");
            ok = false;
        }
    } else {
        println!("Masaüstü KDE Plasma değil: ekran, masaüstü portalının penceresinden seçilecek");
    }
    match input::probe() {
        Ok(()) => println!("uinput: dokunmatik / kalem / klavye kullanılabilir"),
        Err(e) => {
            ok = false;
            println!("uinput: {e:#}\n  Çözüm: şu satırı /etc/udev/rules.d/60-cabledeck.rules dosyasına yazıp yeniden başlatın:\n  {}", input::UDEV_RULE);
        }
    }
    if ok { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_line() {
        let e = entry(Path::new("/opt/cabledeck/cabledeck-host"));
        assert!(e.contains("\nExec=/opt/cabledeck/cabledeck-host\n"));
        assert!(e.contains("X-KDE-Wayland-Interfaces=zkde_screencast_unstable_v1\n"));
        assert!(entry(Path::new("/home/a b/host")).contains("\nExec=\"/home/a b/host\"\n"));
    }
}
