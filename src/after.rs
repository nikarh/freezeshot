//! What is run after a screenshot: the sound, and the user's own commands

use std::{
    error::Error,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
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

/// Longer than most select, and the end of a player that is left behind if this program is killed
const SILENCE_SECONDS: u32 = 60;
const RATE: u32 = 48_000;

fn player(sound: &Sound, file: &Path) -> Result<Child, Box<dyn Error>> {
    Command::new(&sound.player)
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("{}: {error}", sound.player).into())
}

/// Silence that plays while the user selects. An output without sound is soon suspended, and Bluetooth headphones take up
/// to 0.6 s to come back: longer than a shutter sound, which would be lost
pub struct Silence(Child);

impl Silence {
    /// `file` is written for it
    pub fn play(sound: &Sound, file: &Path) -> Result<Self, Box<dyn Error>> {
        write_silence(file)?;
        Ok(Self(player(sound, file)?))
    }
}

impl Drop for Silence {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A WAV file whose samples are a hole, so it takes no room
fn write_silence(path: &Path) -> Result<(), Box<dyn Error>> {
    const SAMPLES: u32 = SILENCE_SECONDS * RATE * 2;
    let mut header = Vec::with_capacity(44);
    header.extend(b"RIFF");
    header.extend((SAMPLES + 36).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16_u32.to_le_bytes());
    // PCM, one channel
    header.extend([1, 0, 1, 0]);
    header.extend(RATE.to_le_bytes());
    header.extend((RATE * 2).to_le_bytes());
    // The bytes and the bits of a sample
    header.extend([2, 0, 16, 0]);
    header.extend(b"data");
    header.extend(SAMPLES.to_le_bytes());
    let mut file = File::create(path)?;
    file.write_all(&header)?;
    Ok(file.set_len(u64::from(SAMPLES) + 44)?)
}

/// Plays while the picture is still being made. The silence ends after it
pub fn play(sound: &Sound, silence: Option<Silence>) -> Result<JoinHandle<()>, Box<dyn Error>> {
    let mut child = player(sound, &sound.file)?;
    Ok(thread::spawn(move || {
        let _ = child.wait();
        drop(silence);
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
