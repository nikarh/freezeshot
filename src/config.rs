//! The settings, from `config.toml`. What happens after a screenshot is all off without one

use std::{env, error::Error, fs, io::ErrorKind, path::PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    pub sticky_edges: StickyEdges,
    pub preview: Preview,
    pub sound: Sound,
    pub hook: Hook,
}

/// The pointer is held on its screen, so the edge to the next one is as easy to hit as any other
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StickyEdges {
    pub enabled: bool,
    /// How far it has to be pushed against the edge to get to the next screen, in the compositor's units
    pub distance: u16,
    /// Seconds without a push after which that begins again
    pub pause: f64,
}

/// The picture, in a corner of its screen for a while
#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Preview {
    pub enabled: bool,
    pub seconds: f64,
    pub corner: Corner,
    /// The most room the picture gets. It keeps its proportions, and a small one its size
    pub width: u16,
    pub height: u16,
    /// From the edges of the screen
    pub margin: u16,
    pub border: u16,
    pub border_color: Color,
    pub radius: u16,
    /// How far the shadow reaches
    pub shadow: u16,
    /// Run by a click on it, with the same environment as the hook
    pub click: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Sound {
    pub enabled: bool,
    /// From the folder of config.toml, unless it is a whole path
    pub file: PathBuf,
    /// Given the file
    pub player: String,
    /// Plays silence while the user selects, for outputs that are slow to wake up
    pub wake_output: bool,
}

#[derive(Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hook {
    /// Run by the shell after each screenshot
    pub command: String,
}

impl Default for StickyEdges {
    fn default() -> Self {
        Self {
            enabled: true,
            distance: 200,
            pause: 0.2,
        }
    }
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            enabled: false,
            seconds: 4.0,
            corner: Corner::BottomRight,
            width: 320,
            height: 240,
            margin: 24,
            border: 8,
            border_color: Color([0xf0, 0xf1, 0xf6, 0xff]),
            radius: 12,
            shadow: 20,
            click: String::new(),
        }
    }
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            enabled: false,
            file: "/usr/share/sounds/freedesktop/stereo/camera-shutter.oga".into(),
            player: "pw-play".into(),
            wake_output: false,
        }
    }
}

/// `#rrggbb` or `#rrggbbaa`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub [u8; 4]);

impl Color {
    fn parse(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#')?;
        if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        let number = u32::from_str_radix(digits, 16).ok()?;
        match digits.len() {
            6 => Some(Self((number << 8 | 0xff).to_be_bytes())),
            8 => Some(Self(number.to_be_bytes())),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        Self::parse(&text).ok_or_else(|| de::Error::custom(format!("{text:?} is not a colour like \"#f0f1f6\"")))
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let Self([r, g, b, a]) = self;
        to.serialize_str(&format!("#{r:02x}{g:02x}{b:02x}{a:02x}"))
    }
}

impl Config {
    pub fn file() -> Option<PathBuf> {
        let folder = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute())
            .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".config")))?;
        Some(folder.join("freezeshot/config.toml"))
    }

    pub fn load() -> Result<Self, Box<dyn Error>> {
        let Some(file) = Self::file() else {
            return Ok(Self::default());
        };
        let text = match fs::read_to_string(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            text => text.map_err(|error| format!("{}: {error}", file.display()))?,
        };
        let mut config = Self::parse(&text).map_err(|error| format!("{}: {error}", file.display()))?;
        config.sound.file = file.with_file_name("").join(config.sound.file);
        Ok(config)
    }

    fn parse(text: &str) -> Result<Self, Box<dyn Error>> {
        let config: Self = toml::from_str(text)?;
        if !(0.0..=3600.0).contains(&config.preview.seconds) {
            return Err("preview.seconds is not between 0 and 3600".into());
        }
        if !(0.0..=3600.0).contains(&config.sticky_edges.pause) {
            return Err("sticky-edges.pause is not between 0 and 3600".into());
        }
        if config.preview.width == 0 || config.preview.height == 0 {
            return Err("preview.width and preview.height can't be 0".into());
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_left_out_has_its_default() -> Result<(), Box<dyn Error>> {
        assert_eq!(Config::parse("")?, Config::default());
        let config = Config::parse("[preview]\nenabled = true\nborder-color = '#11223344'\ncorner = 'top-left'")?;
        let expected = Preview {
            enabled: true,
            border_color: Color([0x11, 0x22, 0x33, 0x44]),
            corner: Corner::TopLeft,
            ..Preview::default()
        };
        assert_eq!(config.preview, expected);
        assert_eq!(config.sound, Sound::default());
        Ok(())
    }

    #[test]
    fn what_is_written_is_read_again() -> Result<(), Box<dyn Error>> {
        assert_eq!(Config::parse(&toml::to_string(&Config::default())?)?, Config::default());
        Ok(())
    }

    #[test]
    fn mistakes_are_told() {
        for wrong in [
            "[preview]\nenabeld = true",
            "[preview]\nborder-color = 'white'",
            "[preview]\nborder-color = '#+12345'",
            "[preview]\nseconds = -1.0",
            "[preview]\nseconds = nan",
            "[preview]\nwidth = 0",
            "[sticky-edges]\npause = -0.1",
            "[sticky-edges]\ndistance = -1",
        ] {
            assert!(Config::parse(wrong).is_err(), "{wrong}");
        }
    }
}
