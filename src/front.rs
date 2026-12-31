//! Works out "here" from the app that was in front, for launches by hotkey.

use crate::recent::shown;
use crate::settings::{Settings, expand};
use std::ffi::{CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::Command;

const BROWSERS: [&str; 10] = [
    "com.apple.Safari",
    "com.brave.Browser",
    "com.google.Chrome",
    "com.kagi.kagimacOS",
    "com.microsoft.edgemac",
    "com.operasoftware.Opera",
    "com.vivaldi.Vivaldi",
    "company.thebrowser.Browser",
    "org.chromium.Chromium",
    "org.mozilla.firefox",
];

/// Without a window, Finder's place is the Desktop. Views that are not folders,
/// such as Recents, have no path and fail.
const FINDER: &str = r#"with timeout of 60 seconds
    tell application "Finder"
        if (count of Finder windows) is 0 then return POSIX path of (desktop as alias)
        return POSIX path of (target of front Finder window as alias)
    end tell
end timeout"#;

const TERMINAL: &str = r#"with timeout of 60 seconds
    tell application "Terminal" to return tty of selected tab of front window
end timeout"#;

/// The bundle identifier of the app in front. Ask before opening a window: then it is `bring`.
pub fn front_app() -> Option<String> {
    let front = run("/usr/bin/lsappinfo", &["front"]).ok()?;
    bundle_id(&run("/usr/bin/lsappinfo", &["info", "-only", "bundleid", front.trim()]).ok()?)
}

fn bundle_id(info: &str) -> Option<String> {
    let (_, rest) = info.split_once("bundleID=\"")?;
    Some(rest.split_once('"')?.0.to_string())
}

/// The folder that `app` is showing. `None` if it is not an app with a rule.
/// Slow the first time, when macOS asks the user for permission: run it in the background.
pub fn folder(app: &str, settings: &Settings) -> Result<Option<PathBuf>, String> {
    let folder = match app {
        "com.apple.finder" => PathBuf::from(ask("Finder", FINDER)?),
        "com.apple.Terminal" => {
            let tty = ask("Terminal", TERMINAL)?;
            let processes = run("/bin/ps", &["-o", "pid=,ppid=,comm=", "-t", tty.trim_start_matches("/dev/")])?;
            shell(&processes).and_then(current_dir).ok_or("The folder of the Terminal tab could not be read.")?
        }
        browser if BROWSERS.contains(&browser) => expand(&settings.browser_folder),
        _ => return Ok(None),
    };
    match folder.canonicalize() {
        Ok(path) if path.is_dir() => Ok(Some(path)),
        Ok(path) => Err(format!("{} is not a folder.", path.display())),
        Err(error) => Err(format!("{}: {error}", folder.display())),
    }
}

fn ask(app: &str, script: &str) -> Result<String, String> {
    match run("/usr/bin/osascript", &["-e", script]) {
        // Only the line's end: a folder's name may end in a space.
        Ok(answer) => Ok(answer.trim_end_matches('\n').to_string()),
        Err(error) if error.contains("-1743") => Err(format!(
            "bring is not allowed to ask {app} for its folder: see System Settings → Privacy & Security → Automation."
        )),
        Err(_) => Err(format!("{app} is not showing a folder.")),
    }
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program).args(args).output().map_err(|error| format!("{program}: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    String::from_utf8(output.stdout).map_err(|error| format!("{program}: {error}"))
}

/// The tab's own shell, from the `pid ppid command` lines of its processes: the one that
/// the others descend from. `login`, which starts it, belongs to root and cannot be read.
fn shell(processes: &str) -> Option<i32> {
    let processes: Vec<(i32, i32)> = processes
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (pid, parent) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
            let command = words.next()?;
            (command != "login" && !command.ends_with("/login")).then_some((pid, parent))
        })
        .collect();
    let is_ours = |pid: i32| processes.iter().any(|(other, _)| *other == pid);
    processes.iter().find(|(_, parent)| !is_ours(*parent)).map(|(pid, _)| *pid)
}

fn current_dir(pid: i32) -> Option<PathBuf> {
    // SAFETY: the struct is plain data, for which zeros are valid, and the call writes
    // at most the size it is given. The path is only read if all of it was filled in.
    unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let size = size_of_val(&info) as i32;
        let written = libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size);
        if written != size {
            return None;
        }
        let path = CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast());
        (!path.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(path.to_bytes())))
    }
}

/// The app whose permissions apply: the one that `bring` was started from, such as Terminal,
/// or `bring` itself when a shortcut started it. `None` if macOS does not say.
pub fn permission_holder() -> Option<String> {
    // Not in any header, so it may be missing one day.
    // SAFETY: the function has had this signature since macOS 10.14, and only reads the number.
    let holder = unsafe {
        let function = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_get_pid_responsible_for_pid".as_ptr());
        if function.is_null() {
            return None;
        }
        let function: extern "C" fn(libc::pid_t) -> libc::pid_t = std::mem::transmute(function);
        function(libc::getpid())
    };
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: at most the given size is written to `path`.
    let length = unsafe { libc::proc_pidpath(holder, path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(usize::try_from(length).ok()?);
    app_name(&String::from_utf8_lossy(&path))
}

/// `/Applications/Notes.app/Contents/MacOS/Notes` is Notes. A program outside an app has its own name.
fn app_name(path: &str) -> Option<String> {
    let app = path.split('/').find_map(|part| part.strip_suffix(".app"));
    app.or(path.rsplit('/').next()).filter(|name| !name.is_empty()).map(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundle_id_is_read() {
        let info = "\"Finder\" ASN:0x0-0x1: (in front) \n    bundleID=\"com.apple.finder\"\n    bundle path=[ NULL ] \n";
        assert_eq!(bundle_id(info).as_deref(), Some("com.apple.finder"));
        assert_eq!(bundle_id("bundleID=[ NULL ]"), None);
    }

    #[test]
    fn the_shell_is_not_login_nor_what_runs_in_it() {
        assert_eq!(shell(" 1915  1845 login\n 1916  1915 -zsh\n"), Some(1916));
        // Process numbers start again from the bottom, so the order says nothing.
        assert_eq!(shell("  120 99001 vim\n99000  1845 /usr/bin/login\n99001 99000 -zsh\n"), Some(99001));
        assert_eq!(shell(""), None);
    }

    #[test]
    fn the_folder_of_a_process_is_read() {
        let here = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert_eq!(current_dir(std::process::id() as i32), Some(here));
        assert_eq!(current_dir(-1), None);
    }

    #[test]
    fn browsers_use_the_setting_and_other_apps_have_no_folder() {
        let folder_here = tempfile::tempdir().unwrap();
        let real = folder_here.path().canonicalize().unwrap();
        let mut settings = Settings::default();
        settings.browser_folder = real.display().to_string();
        assert_eq!(folder("com.google.Chrome", &settings), Ok(Some(real.clone())));
        assert_eq!(folder("com.microsoft.VSCode", &settings), Ok(None));
        settings.browser_folder = real.join("missing").display().to_string();
        assert!(folder("com.apple.Safari", &settings).is_err());
    }

    #[test]
    #[ignore = "asks the real Finder and Terminal, which must be running"]
    fn real_apps_answer() {
        println!("front app: {:?}", front_app());
        for app in ["com.apple.finder", "com.apple.Terminal", "com.google.Chrome"] {
            let start = std::time::Instant::now();
            println!("{app}: {:?} in {:?}", folder(app, &Settings::default()), start.elapsed());
        }
    }

    #[test]
    fn the_holder_of_the_permissions_has_a_name() {
        let code = "/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper.app/Contents/MacOS/Code Helper";
        assert_eq!(app_name(code).as_deref(), Some("Visual Studio Code"));
        assert_eq!(app_name("/opt/homebrew/bin/bring").as_deref(), Some("bring"));
        assert_eq!(app_name(""), None);
        assert!(permission_holder().is_some());
    }
}
