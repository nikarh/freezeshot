//! What is run after a screenshot: the sound, and the user's own commands

use std::{
    error::Error,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    thread::{self, JoinHandle},
};

use crate::{config::Sound, geometry::Size};

/// What a command gets to know of a screenshot
#[derive(Clone)]
pub struct Taken {
    /// None if it went to the clipboard
    pub file: Option<PathBuf>,
    pub png: Arc<Vec<u8>>,
    pub size: Size,
    /// The screen's name
    pub output: String,
}

/// Plays while the picture is still being made
pub fn play(sound: &Sound) -> Result<JoinHandle<()>, Box<dyn Error>> {
    let mut child = Command::new(&sound.player)
        .arg(&sound.file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("{}: {error}", sound.player))?;
    Ok(thread::spawn(move || {
        let _ = child.wait();
    }))
}

/// Runs a command with the picture as its input. Nothing waits for it but the thread
pub fn run(command: &str, taken: &Taken) -> Result<JoinHandle<()>, Box<dyn Error>> {
    let mut shell = Command::new("sh");
    shell
        .args(["-c", command])
        .env("FREEZESHOT_WIDTH", taken.size.0.to_string())
        .env("FREEZESHOT_HEIGHT", taken.size.1.to_string())
        .env("FREEZESHOT_OUTPUT", &taken.output)
        .env_remove("FREEZESHOT_FILE")
        .stdin(Stdio::piped());
    if let Some(file) = &taken.file {
        shell.env("FREEZESHOT_FILE", file);
    }
    let mut child = shell.spawn()?;
    let png = Arc::clone(&taken.png);
    Ok(thread::spawn(move || {
        if let Some(mut input) = child.stdin.take() {
            // It doesn't have to read it
            let _ = input.write_all(&png);
        }
        let _ = child.wait();
    }))
}
