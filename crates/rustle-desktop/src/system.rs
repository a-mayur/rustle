//! What the operating system provides: clipboard, notifications, start at login.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use auto_launch::{AutoLaunch, AutoLaunchBuilder, MacOSLaunchMode, WindowsEnableMode};

/// File types that make a copied link a download link. Without this, every copied web
/// address would open the add dialog.
const DOWNLOAD_TYPES: &[&str] = &[
    "7z", "aac", "apk", "appimage", "avi", "bin", "bz2", "csv", "deb", "dmg", "doc", "docx",
    "epub", "exe", "flac", "gz", "img", "iso", "jar", "m4a", "m4v", "mkv", "mov", "mp3", "mp4",
    "msi", "ogg", "parquet", "pdf", "pkg", "ppt", "pptx", "rar", "rpm", "tar", "tgz", "txz", "wav",
    "webm", "xls", "xlsx", "xz", "zip", "zst",
];

/// The copied text as a URL, when it is a link to a downloadable file.
fn download_link(text: &str) -> Option<String> {
    let url = reqwest::Url::parse(text.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let (_, ext) = url.path().rsplit_once('.')?;
    DOWNLOAD_TYPES
        .contains(&ext.to_ascii_lowercase().as_str())
        .then(|| url.to_string())
}

/// The system clipboard. It is read only while watching is on.
#[derive(Default)]
pub struct Clipboard {
    open: Mutex<Option<arboard::Clipboard>>,
    /// The newest text already seen, so a link is offered once.
    seen: Mutex<Option<String>>,
    watching: AtomicBool,
}

impl Clipboard {
    fn with<T>(
        &self,
        f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>,
    ) -> Result<T, String> {
        let mut open = self.open.lock().unwrap();
        let clipboard = match &mut *open {
            Some(c) => c,
            none => none.insert(arboard::Clipboard::new().map_err(|e| e.to_string())?),
        };
        f(clipboard).map_err(|e| e.to_string())
    }

    /// Copy `text` without offering it as a download.
    pub fn copy(&self, text: &str) -> Result<(), String> {
        *self.seen.lock().unwrap() = Some(text.to_string());
        self.with(|c| c.set_text(text))
            .map_err(|e| format!("cannot copy: {e}"))
    }

    /// What is on the clipboard now is not offered, only what is copied later.
    pub fn watch(&self, on: bool) -> Result<(), String> {
        if on && !self.watching.load(Ordering::Relaxed) {
            let now = self
                .with(|c| Ok(c.get_text().ok()))
                .map_err(|e| format!("cannot watch the clipboard: {e}"))?;
            *self.seen.lock().unwrap() = now;
        }
        self.watching.store(on, Ordering::Relaxed);
        Ok(())
    }

    /// The download link copied since the last call, if any.
    fn poll(&self) -> Option<String> {
        if !self.watching.load(Ordering::Relaxed) {
            return None;
        }
        let text = self.with(|c| c.get_text()).ok()?;
        let mut seen = self.seen.lock().unwrap();
        if seen.as_deref() == Some(&text) {
            return None;
        }
        let link = download_link(&text);
        *seen = Some(text);
        link
    }

    /// Call `found` with every download link that is copied while watching is on.
    pub fn start(self: &Arc<Self>, found: impl Fn(String) + Send + 'static) {
        let me = self.clone();
        // A thread of its own, because reading the clipboard waits for the program that owns it.
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                if let Some(url) = me.poll() {
                    found(url);
                }
            }
        });
    }
}

/// Show a desktop notification. Failure is only logged: the list shows the same news.
pub fn notify(title: &'static str, body: String) {
    std::thread::spawn(move || {
        let mut n = notify_rust::Notification::new();
        n.appname("Rustle").summary(title).body(&body);
        #[cfg(target_os = "linux")]
        n.icon("rustle");
        // The Windows installer registers this id with the Start menu shortcut.
        #[cfg(windows)]
        n.app_id("Rustle.Desktop");
        // The bundle id from packaging/macos.sh. It can be set once, so later calls fail.
        #[cfg(target_os = "macos")]
        let _ = notify_rust::set_application("io.github.a-mayur.rustle");
        if let Err(e) = n.show() {
            eprintln!("rustle-desktop: cannot show a notification: {e}");
        }
    });
}

/// The entry that starts Rustle, without its window, when the user signs in.
pub fn autostart() -> Result<AutoLaunch, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_str().ok_or("the program path is not valid text")?;
    AutoLaunchBuilder::new()
        .set_app_name("Rustle")
        .set_app_path(exe)
        .set_args(&["--hidden"])
        .set_windows_enable_mode(WindowsEnableMode::CurrentUser)
        .set_macos_launch_mode(MacOSLaunchMode::LaunchAgent)
        .build()
        .map_err(|e| e.to_string())
}

/// Show an error that keeps the app from starting. There is no window yet to show it in.
pub fn fatal(message: &str) {
    eprintln!("rustle-desktop: {message}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Rustle cannot start")
        .set_description(message)
        .show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_to_files_are_download_links() {
        for ok in [
            "https://x.org/a.iso",
            " http://x.org/b/File.ZIP?token=1\n",
            "https://x.org/a.tar.gz",
        ] {
            assert!(download_link(ok).is_some(), "{ok}");
        }
        for no in [
            "https://x.org/",
            "https://x.org/page.html",
            "https://iso",
            "ftp://x.org/a.iso",
            "a.iso",
            "see https://x.org/a.iso",
            "",
        ] {
            assert!(download_link(no).is_none(), "{no}");
        }
    }
}
