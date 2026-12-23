//! Screenshots of a frozen screen: a click takes the whole screen, a drag a region. See README.md

// musl's own allocator is slow
#[cfg(target_env = "musl")]
extern crate libmimalloc_sys as _;

mod after;
mod card;
mod config;
mod frame;
mod geometry;
mod label;
mod memory;
mod overlay;
mod service;
mod watch;

use std::{
    env,
    error::Error,
    ffi::OsStr,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::Arc,
    thread::{self, JoinHandle},
};

use after::{Silence, Taken};
use config::{Config, Sound};
use overlay::{Freezer, Shot};

const USAGE: &str = "Usage: freezeshot copy         to the clipboard
       freezeshot save FOLDER  as FOLDER/<date>_<time>.png
       freezeshot serve [--no-reload] [FOLDER]
                               waits in the background to do the above at once, and saves only to FOLDER.
                               Changes of the config file count at once, or with --no-reload never
       freezeshot config       checks the config file and prints all settings

A click takes the whole screen, a drag a region. While dragging, Space moves the region and Shift keeps it square.
Escape cancels.
";

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Clipboard,
    Folder(PathBuf),
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let first = args.next();
    if first.as_deref() == Some(OsStr::new("serve")) {
        let (options, folders): (Vec<_>, Vec<_>) = args.partition(|arg| arg.as_bytes().starts_with(b"--"));
        if folders.len() > 1 || options.iter().any(|option| option != "--no-reload") {
            let _ = io::stderr().write_all(USAGE.as_bytes());
            return ExitCode::FAILURE;
        }
        let folder = folders.first().map(absolute).transpose();
        return finish(folder.and_then(|folder| service::serve(folder.as_deref(), options.is_empty())));
    }
    let target = match (first.as_deref().and_then(|a| a.to_str()), args.next()) {
        (Some("copy"), None) => Target::Clipboard,
        (Some("save"), Some(folder)) => match absolute(folder) {
            Ok(folder) => Target::Folder(folder),
            Err(error) => return finish(Err(error)),
        },
        (Some("config"), None) => return finish(print_config()),
        (Some("-V" | "--version"), None) => {
            let _ = writeln!(io::stdout(), "freezeshot {}", env!("FREEZESHOT_VERSION"));
            return ExitCode::SUCCESS;
        }
        (Some("-h" | "--help"), None) => {
            let _ = io::stdout().write_all(USAGE.as_bytes());
            return ExitCode::SUCCESS;
        }
        _ => {
            let _ = io::stderr().write_all(USAGE.as_bytes());
            return ExitCode::FAILURE;
        }
    };
    finish(run(&target))
}

fn finish(result: Result<(), Box<dyn Error>>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "freezeshot: {error}");
            ExitCode::FAILURE
        }
    }
}

fn absolute(folder: impl AsRef<Path>) -> Result<PathBuf, Box<dyn Error>> {
    Ok(std::path::absolute(folder)?)
}

fn run(target: &Target) -> Result<(), Box<dyn Error>> {
    if service::ask(target) {
        return Ok(());
    }
    let Some(lock) = lock()? else {
        return Ok(());
    };
    // A mistake in it costs no screenshot
    let config = complain(Config::load()).unwrap_or_default();
    let started = take(&mut Freezer::new()?, target, &config, false)?;
    // The next one can start meanwhile
    drop(lock);
    for command in started {
        let _ = command.join();
    }
    Ok(())
}

/// Takes one, and gives what still runs because of it. A preview needs someone who stays, and takes it away again
fn take(
    freezer: &mut Freezer,
    target: &Target,
    config: &Config,
    stays: bool,
) -> Result<Vec<JoinHandle<()>>, Box<dyn Error>> {
    let (silence, shot) = thread::scope(|scope| {
        // Beside the freezing, which waits for nothing
        let silence = scope.spawn(|| play_silence(&config.sound));
        let shot = freezer.screenshot(config.sticky_edges);
        (silence.join().ok().flatten(), shot)
    });
    let Some(shot) = shot? else {
        return Ok(Vec::new());
    };
    let done = finish_shot(freezer, &shot, target, config, stays, silence);
    freezer.forget(&shot)?;
    done
}

/// If the user wants it. What goes wrong is told when the sound itself is played
fn play_silence(sound: &Sound) -> Option<Silence> {
    if !sound.enabled || !sound.wake_output {
        return None;
    }
    Silence::play(sound, &runtime_file("wav").ok()?).ok()
}

fn finish_shot(
    freezer: &mut Freezer,
    shot: &Shot,
    target: &Target,
    config: &Config,
    stays: bool,
    silence: Option<Silence>,
) -> Result<Vec<JoinHandle<()>>, Box<dyn Error>> {
    let mut started = Vec::new();
    if config.sound.enabled {
        started.extend(complain(after::play(&config.sound, silence)));
    }
    let png = shot.picture.png()?;
    let file = match target {
        Target::Clipboard => copy(&png).map(|()| None)?,
        Target::Folder(folder) => Some(save(folder, &png)?),
    };
    let taken = Taken {
        file,
        png: Arc::new(png),
        size: shot.picture.size,
        output: shot.output_name.clone(),
    };
    if !config.hook.command.is_empty() {
        started.extend(complain(after::run(&config.hook.command, &taken)));
    }
    if stays && config.preview.enabled {
        complain(freezer.preview(shot, &config.preview, taken));
    }
    Ok(started)
}

/// Says what went wrong and goes on
fn complain<T>(result: Result<T, Box<dyn Error>>) -> Option<T> {
    result
        .inspect_err(|error| {
            let _ = writeln!(io::stderr(), "freezeshot: {error}");
        })
        .ok()
}

fn print_config() -> Result<(), Box<dyn Error>> {
    let file = Config::file().ok_or("neither XDG_CONFIG_HOME nor HOME is set")?;
    let settings = toml::to_string(&Config::load()?)?;
    Ok(write!(io::stdout(), "# {}\n\n{settings}", file.display())?)
}

/// A file of this compositor's: a nested one is another screen
fn runtime_file(extension: &str) -> Result<PathBuf, Box<dyn Error>> {
    let folder = env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let display = env::var("WAYLAND_DISPLAY").unwrap_or_default().replace('/', "_");
    Ok(Path::new(&folder).join(format!("freezeshot-{display}.{extension}")))
}

/// One screenshot at a time, until it is saved. The kernel lets go of the lock when the process ends, however it ends
fn lock() -> Result<Option<File>, Box<dyn Error>> {
    let file = File::create(runtime_file("lock")?)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn copy(png: &[u8]) -> Result<(), Box<dyn Error>> {
    // It stays behind to answer whoever pastes
    let mut child = Command::new("wl-copy")
        .args(["-t", "image/png"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| format!("wl-copy: {error}"))?;
    child.stdin.take().ok_or("wl-copy has no input")?.write_all(png)?;
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("wl-copy: {status}").into())
    }
}

fn save(folder: &Path, png: &[u8]) -> Result<PathBuf, Box<dyn Error>> {
    fs::create_dir_all(folder)?;
    let time = jiff::ZonedDateTime::now().strftime("%Y-%m-%d_%H-%M-%S").to_string();
    for attempt in 1..100 {
        let name = if attempt == 1 {
            format!("{time}.png")
        } else {
            format!("{time}_{attempt}.png")
        };
        let path = folder.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => return Ok(file.write_all(png).map(|()| path)?),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err("too many screenshots in one second".into())
}
