//! Waiting in the background with everything ready, so that a key only has to say what to do

use std::{
    error::Error,
    io::{self, Read, Write},
    os::{
        fd::AsFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    time::Duration,
};

use crate::{Target, complain, config::Config, lock, overlay::Freezer, runtime_file, take, watch::Watch};

/// Longer than an answer takes, shorter than anyone waits for a key. A service that is busy with a screenshot doesn't
/// answer, and holds the lock
const ANSWER: Duration = Duration::from_millis(100);
const YES: u8 = b'y';
const NO: u8 = b'n';

impl Target {
    fn encode(&self) -> Vec<u8> {
        match self {
            Self::Clipboard => b"c".to_vec(),
            Self::Folder(folder) => [b"s", folder.as_os_str().as_bytes()].concat(),
        }
    }

    fn decode(request: &[u8]) -> Option<Self> {
        match request.split_first()? {
            (b'c', []) => Some(Self::Clipboard),
            (b's', folder) => Some(Self::Folder(std::ffi::OsString::from_vec(folder.to_vec()).into())),
            _ => None,
        }
    }
}

/// Whether there is a service, and it does it
pub fn ask(target: &Target) -> bool {
    let answer = || -> Result<u8, Box<dyn Error>> {
        let mut stream = UnixStream::connect(runtime_file("sock")?)?;
        stream.set_read_timeout(Some(ANSWER))?;
        stream.set_write_timeout(Some(ANSWER))?;
        stream.write_all(&target.encode())?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut answer = [0];
        stream.read_exact(&mut answer)?;
        let [answer] = answer;
        Ok(answer)
    };
    matches!(answer(), Ok(YES))
}

/// The config, and what tells that it changed
struct Settings {
    config: Config,
    watch: Option<Watch>,
}

impl Settings {
    fn new(reload: bool) -> Self {
        let mut settings = Self {
            config: Config::default(),
            watch: None,
        };
        settings.read(reload);
        settings
    }

    /// One with a mistake in it changes nothing
    fn read(&mut self, again: bool) {
        // First, so a change while it is read is seen
        self.watch = Config::file().filter(|_| again).and_then(|file| {
            complain(Watch::new(&file).map_err(|error| format!("can't watch the config: {error}").into()))
        });
        if let Some(config) = complain(Config::load()) {
            self.config = config;
        }
    }

    fn refresh(&mut self) {
        if self.watch.as_ref().is_some_and(Watch::changed) {
            self.read(true);
        }
    }
}

pub fn serve(folder: Option<&Path>, reload: bool) -> Result<(), Box<dyn Error>> {
    let socket = runtime_file("sock")?;
    if UnixStream::connect(&socket).is_ok() {
        return Err("it runs already".into());
    }
    // Left behind by one that is gone
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    listener.set_nonblocking(true)?;

    let mut settings = Settings::new(reload);
    let mut freezer = Freezer::new()?;
    freezer.watch();
    loop {
        if freezer.stale_in() == Some(Duration::ZERO) {
            freezer.warm();
        }
        freezer.look_after_preview();
        let timeout = [freezer.stale_in(), freezer.preview_due()].into_iter().flatten().min();
        let mut others = vec![listener.as_fd()];
        others.extend(settings.watch.as_ref().map(AsFd::as_fd));
        if !freezer.wait(&others, timeout)? {
            continue;
        }
        settings.refresh();
        let Some(target) = accept(&listener, folder) else {
            continue;
        };
        if let Some(_lock) = lock()?
            && let Err(error) = take(&mut freezer, &target, &settings.config, true)
        {
            let _ = writeln!(io::stderr(), "freezeshot: {error}");
        }
        // Keys that came in the meantime
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(&[YES]);
        }
    }
}

/// Any program of the user can ask, so it decides nothing but when: the folder is the service's own
fn accept(listener: &UnixListener, folder: Option<&Path>) -> Option<Target> {
    let (mut stream, _) = listener.accept().ok()?;
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(ANSWER)).ok()?;
    let mut request = Vec::new();
    (&stream).take(4097).read_to_end(&mut request).ok()?;
    let target = Target::decode(&request).filter(|target| match target {
        Target::Clipboard => true,
        Target::Folder(asked) => Some(asked.as_path()) == folder,
    });
    stream.write_all(&[if target.is_some() { YES } else { NO }]).ok()?;
    target
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_arrives_as_it_was_sent() {
        for target in [Target::Clipboard, Target::Folder("/home/a b/Bilder ü".into())] {
            assert_eq!(Target::decode(&target.encode()), Some(target));
        }
        assert_eq!(Target::decode(b""), None);
        assert_eq!(Target::decode(b"cx"), None);
    }
}
