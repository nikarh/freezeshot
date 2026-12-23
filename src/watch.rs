//! Tells when a file is another one or has other content, without looking at it again and again

use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs,
    mem::MaybeUninit,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path, PathBuf},
};

use rustix::{
    fs::inotify::{self, CreateFlags, Reader, WatchFlags},
    io::Errno,
};

/// As many as the kernel follows
const MOST_LINKS: usize = 40;

/// Of the files in a folder: only once they are written, so nobody sees half of one
const CHANGES: WatchFlags = WatchFlags::CREATE
    .union(WatchFlags::CLOSE_WRITE)
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::DELETE)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF)
    .union(WatchFlags::ONLYDIR);

pub struct Watch {
    inotify: OwnedFd,
    /// The folders by the kernel's number, and what matters in them
    places: Vec<(i32, OsString)>,
}

impl Watch {
    pub fn new(file: &Path) -> Result<Self, Box<dyn Error>> {
        let inotify = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
        let mut places = Vec::new();
        for (folder, name) in places_of(file) {
            places.push((inotify::add_watch(&inotify, &folder, CHANGES)?, name));
        }
        Ok(Self { inotify, places })
    }

    /// Whether there was a change since the last time. What is watched may be out of date after one
    pub fn changed(&self) -> bool {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut events = Reader::new(&self.inotify, &mut buffer);
        let mut changed = false;
        loop {
            match events.next() {
                // One without a name is about the folder itself, or says that some were lost
                Ok(event) => {
                    changed |= event.file_name().is_none_or(|name| {
                        let name = OsStr::from_bytes(name.to_bytes());
                        self.places
                            .iter()
                            .any(|(folder, watched)| *folder == event.wd() && watched == name)
                    });
                }
                Err(Errno::INTR) => {}
                Err(_) => return changed,
            }
        }
    }
}

impl AsFd for Watch {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.inotify.as_fd()
    }
}

/// The folders and names that decide what is found at a path: the file itself, each link on the way to it, and the first
/// folder that is missing
fn places_of(file: &Path) -> Vec<(PathBuf, OsString)> {
    let mut places = Vec::new();
    let mut rest = file.to_path_buf();
    for _ in 0..=MOST_LINKS {
        let mut at = PathBuf::new();
        let mut parts = rest.components();
        let target = loop {
            let Some(part) = parts.next() else {
                return places;
            };
            let Component::Normal(name) = part else {
                at.push(part);
                continue;
            };
            let path = at.join(name);
            let found = fs::symlink_metadata(&path);
            let is_link = found.as_ref().is_ok_and(fs::Metadata::is_symlink);
            if is_link || found.is_err() || parts.as_path().as_os_str().is_empty() {
                places.push((at.clone(), name.to_owned()));
            }
            if found.is_err() {
                return places;
            }
            if is_link && let Ok(target) = fs::read_link(&path) {
                break at.join(target).join(parts.as_path());
            }
            at = path;
        };
        rest = target;
    }
    places
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Result<Self, Box<dyn Error>> {
            let path = std::env::temp_dir().join(format!("freezeshot-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path)?;
            Ok(Self(fs::canonicalize(path)?))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_is_watched_however_it_changes() -> Result<(), Box<dyn Error>> {
        let folder = Folder::new("file")?;
        let file = folder.0.join("config.toml");
        fs::write(&file, "1")?;
        let watch = Watch::new(&file)?;
        assert!(!watch.changed());
        fs::write(&file, "2")?;
        assert!(watch.changed());
        assert!(!watch.changed());

        // Reading it and what else is in the folder don't matter
        fs::read(&file)?;
        fs::write(folder.0.join("other"), "3")?;
        assert!(!watch.changed());
        fs::rename(folder.0.join("other"), &file)?;
        assert!(watch.changed());
        fs::remove_file(&file)?;
        assert!(watch.changed());
        Ok(())
    }

    #[test]
    fn links_and_what_they_lead_to_are_watched() -> Result<(), Box<dyn Error>> {
        let folder = Folder::new("links")?;
        let path = |name: &str| folder.0.join(name);
        fs::create_dir(path("dotfiles"))?;
        fs::create_dir(path("config"))?;
        fs::write(path("dotfiles/real"), "1")?;
        symlink("../dotfiles/real", path("config/config.toml"))?;
        symlink("config", path("linked"))?;
        let file = path("linked/config.toml");

        let watch = Watch::new(&file)?;
        fs::write(path("dotfiles/real"), "2")?;
        assert!(watch.changed());
        fs::remove_file(path("config/config.toml"))?;
        assert!(watch.changed());
        fs::remove_file(path("linked"))?;
        assert!(watch.changed());

        symlink("linked", path("linked"))?;
        assert_eq!(places_of(&file).len(), MOST_LINKS + 1);
        Ok(())
    }

    #[test]
    fn a_folder_that_is_missing_is_waited_for() -> Result<(), Box<dyn Error>> {
        let folder = Folder::new("missing")?;
        let file = folder.0.join("a/b/config.toml");
        for (new, what) in [("a", "a"), ("a/b", "b"), ("a/b/config.toml", "config.toml")] {
            let watch = Watch::new(&file)?;
            assert_eq!(places_of(&file).last().map(|(_, name)| name.clone()), Some(what.into()));
            if new == "a/b/config.toml" {
                fs::write(folder.0.join(new), "1")?;
            } else {
                fs::create_dir(folder.0.join(new))?;
            }
            assert!(watch.changed(), "{new}");
        }
        Ok(())
    }
}
