//! What the end-to-end tests, the benchmark and the recordings need around freezeshot in a headless compositor:
//!
//! - `stagehand input WIDTH HEIGHT`: a mouse and a keyboard, told on stdin what to do, one command a line: `move X Y`
//!   (in the layout, WIDTH by HEIGHT), `down`, `up`, `key CODE 1|0` (evdev's codes), `sleep MS`, `until MS`. Answers
//!   each with the time it was done.
//! - `stagehand watch OUTPUT X Y WIDTH HEIGHT FILE`: every new picture of a part of a screen, or of all of it with a
//!   WIDTH of 0, until stdin closes. FILE gets the pixels (BGRX) one after the other, stdout `<time> <width> <height>` for each.
//! - `stagehand stopwatch [bars]`: a window with a stopwatch that starts at the time given on stdin, with `bars` also
//!   as bits that can be read back from a picture.
//!
//! All times are milliseconds of the monotonic clock.

use std::{
    error::Error,
    fs::File,
    io::{self, BufRead, Write},
    os::{fd::AsFd, unix::fs::FileExt},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use rustix::{
    fs::{MemfdFlags, memfd_create},
    time::{ClockId, clock_gettime},
};
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_keyboard::KeymapFormat,
        wl_output::{self, WlOutput},
        wl_pointer::ButtonState,
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::{
    screencopy::v1::client::{
        zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
        zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    },
    virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    },
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes { include "evdev+aliases(qwerty)" };
    xkb_types { include "complete" };
    xkb_compat { include "complete" };
    xkb_symbols { include "pc+us+inet(evdev)" };
};"#;
const BTN_LEFT: u32 = 0x110;
const KEY_LEFTCTRL: u32 = 29;
const KEY_LEFTSHIFT: u32 = 42;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["input", width, height] => input((width.parse()?, height.parse()?)),
        ["watch", output, x, y, width, height, file] => watch(
            output,
            [x.parse()?, y.parse()?, width.parse()?, height.parse()?],
            &File::create(file)?,
        ),
        ["stopwatch"] => stopwatch(false),
        ["stopwatch", "bars"] => stopwatch(true),
        _ => Err("see the source for what it does".into()),
    }
}

#[allow(clippy::cast_precision_loss)]
fn now() -> f64 {
    let time = clock_gettime(ClockId::Monotonic);
    time.tv_sec as f64 * 1e3 + time.tv_nsec as f64 / 1e6
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const fn whole(ms: f64) -> u32 {
    ms as u64 as u32
}

fn say(line: std::fmt::Arguments) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

#[derive(Default)]
struct State {
    /// The output being looked for, and what was found
    wanted: String,
    output: Option<WlOutput>,
    /// Of the frame being captured
    buffer: Option<(Format, u32, u32, u32)>,
    ready: Option<f64>,
    failed: bool,
    /// Of the stopwatch's window
    size: Option<(i32, i32)>,
    draw: bool,
    closed: bool,
}

fn connect() -> Result<(GlobalList, EventQueue<State>)> {
    Ok(registry_queue_init(&Connection::connect_to_env()?)?)
}

fn shared(
    shm: &WlShm,
    size: (i32, i32),
    stride: i32,
    format: Format,
    qh: &QueueHandle<State>,
) -> Result<(File, WlBuffer)> {
    let file = File::from(memfd_create("stagehand", MemfdFlags::CLOEXEC)?);
    let bytes = stride * size.1;
    file.set_len(u64::try_from(bytes)?)?;
    let pool = shm.create_pool(file.as_fd(), bytes, qh, ());
    let buffer = pool.create_buffer(0, size.0, size.1, stride, format, qh, ());
    pool.destroy();
    Ok((file, buffer))
}

// Mouse and keyboard

fn input(layout: (u32, u32)) -> Result<()> {
    let (globals, mut queue) = connect()?;
    let qh = queue.handle();
    let mut state = State::default();
    let seat: WlSeat = globals.bind(&qh, 1..=1, ())?;
    let pointer = globals
        .bind::<ZwlrVirtualPointerManagerV1, _, _>(&qh, 1..=1, ())?
        .create_virtual_pointer(Some(&seat), &qh, ());
    let keyboard = globals
        .bind::<ZwpVirtualKeyboardManagerV1, _, _>(&qh, 1..=1, ())?
        .create_virtual_keyboard(&seat, &qh, ());
    let keymap = File::from(memfd_create("keymap", MemfdFlags::CLOEXEC)?);
    keymap.write_all_at(format!("{KEYMAP}\0").as_bytes(), 0)?;
    keyboard.keymap(
        KeymapFormat::XkbV1.into(),
        keymap.as_fd(),
        u32::try_from(KEYMAP.len() + 1)?,
    );
    queue.roundtrip(&mut state)?;
    say(format_args!("{:.3} ready", now()))?;

    let mut modifiers = 0;
    for line in io::stdin().lock().lines() {
        let line = line?;
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["move", x, y] => {
                pointer.motion_absolute(whole(now()), x.parse()?, y.parse()?, layout.0, layout.1);
                pointer.frame();
            }
            ["by", x, y] => {
                pointer.motion(whole(now()), x.parse()?, y.parse()?);
                pointer.frame();
            }
            ["down"] => {
                pointer.button(whole(now()), BTN_LEFT, ButtonState::Pressed);
                pointer.frame();
            }
            ["up"] => {
                pointer.button(whole(now()), BTN_LEFT, ButtonState::Released);
                pointer.frame();
            }
            ["key", code, pressed] => {
                let (code, pressed): (u32, u32) = (code.parse()?, pressed.parse()?);
                keyboard.key(whole(now()), code, pressed);
                let modifier = match code {
                    KEY_LEFTSHIFT => 1,
                    KEY_LEFTCTRL => 4,
                    _ => 0,
                };
                if modifier != 0 {
                    modifiers = if pressed == 1 {
                        modifiers | modifier
                    } else {
                        modifiers & !modifier
                    };
                    keyboard.modifiers(modifiers, 0, 0, 0);
                }
            }
            ["sleep", ms] => thread::sleep(Duration::from_secs_f64(ms.parse::<f64>()? / 1e3)),
            ["until", ms] => {
                thread::sleep(Duration::from_secs_f64((ms.parse::<f64>()? - now()).max(0.0) / 1e3));
            }
            _ => return Err(format!("what is {line}?").into()),
        }
        let done = now();
        queue.roundtrip(&mut state)?;
        say(format_args!("{done:.3} {line}"))?;
    }
    Ok(())
}

// The screen

fn watch(output: &str, [x, y, width, height]: [i32; 4], file: &File) -> Result<()> {
    let (globals, mut queue) = connect()?;
    let qh = queue.handle();
    let mut state = State {
        wanted: output.into(),
        ..State::default()
    };
    let shm: WlShm = globals.bind(&qh, 1..=1, ())?;
    let copier: ZwlrScreencopyManagerV1 = globals.bind(&qh, 3..=3, ())?;
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            let _: WlOutput = globals.registry().bind(global.name, 4, &qh, ());
        }
    }
    queue.roundtrip(&mut state)?;
    let output = state.output.clone().ok_or("no such output")?;

    let stop = Arc::new(AtomicBool::new(false));
    let stopping = Arc::clone(&stop);
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        stopping.store(true, Ordering::Relaxed);
        // It may wait for a change of the screen that never comes
        thread::sleep(Duration::from_millis(300));
        std::process::exit(0);
    });

    let mut memory: Option<(File, WlBuffer, u32)> = None;
    let (mut offset, mut first) = (0, true);
    while !stop.load(Ordering::Relaxed) {
        state.buffer = None;
        state.ready = None;
        let frame = if width == 0 {
            copier.capture_output(0, &output, &qh, ())
        } else {
            copier.capture_output_region(0, &output, x, y, width, height, &qh, ())
        };
        while state.buffer.is_none() && !state.failed {
            queue.blocking_dispatch(&mut state)?;
        }
        queue.roundtrip(&mut state)?;
        let (format, width, height, stride) = state.buffer.ok_or("the capture failed")?;
        if memory.is_none() {
            let size = (i32::try_from(width)?, i32::try_from(height)?);
            let (file, buffer) = shared(&shm, size, i32::try_from(stride)?, format, &qh)?;
            memory = Some((file, buffer, stride * height));
        }
        let (pixels, buffer, bytes) = memory.as_ref().ok_or("no memory")?;
        if first {
            frame.copy(buffer);
        } else {
            frame.copy_with_damage(buffer);
        }
        first = false;
        while state.ready.is_none() && !state.failed {
            queue.blocking_dispatch(&mut state)?;
        }
        if state.failed {
            return Err("the capture failed".into());
        }
        let mut picture = vec![0; usize::try_from(*bytes)?];
        pixels.read_exact_at(&mut picture, 0)?;
        file.write_all_at(&picture, offset)?;
        offset += u64::from(*bytes);
        let time = state.ready.unwrap_or_default();
        say(format_args!("{time:.3} {width} {height} {stride} {format:?}"))?;
        frame.destroy();
    }
    Ok(())
}

// The stopwatch

/// Bits of the time in milliseconds, in the bars
const BITS: usize = 14;
const BARS: usize = 24;

fn stopwatch(bars: bool) -> Result<()> {
    let (globals, mut queue) = connect()?;
    let qh = queue.handle();
    let mut state = State::default();
    let compositor: WlCompositor = globals.bind(&qh, 4..=6, ())?;
    let shm: WlShm = globals.bind(&qh, 1..=1, ())?;
    let shell: XdgWmBase = globals.bind(&qh, 1..=1, ())?;
    let surface = compositor.create_surface(&qh, ());
    let window = shell.get_xdg_surface(&surface, &qh, ());
    let toplevel = window.get_toplevel(&qh, ());
    toplevel.set_app_id("stopwatch".into());
    toplevel.set_title("Stopwatch".into());
    surface.commit();

    let font = Command::new("fc-match")
        .args(["-f", "%{file}", "monospace:bold"])
        .output()?;
    let font = std::fs::read(String::from_utf8(font.stdout)?)?;
    let font = FontRef::from_index(&font, 0).ok_or("no font")?;
    let mut context = ScaleContext::new();

    let start = Arc::new(AtomicU64::new(f64::MAX.to_bits()));
    let given = Arc::clone(&start);
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(std::result::Result::ok) {
            let time = line.trim().parse().unwrap_or(f64::MAX);
            given.store(time.to_bits(), Ordering::Relaxed);
        }
    });

    let mut buffers: Vec<(File, WlBuffer)> = Vec::new();
    let mut turn = 0;
    while !state.closed {
        queue.blocking_dispatch(&mut state)?;
        let Some(size) = state.size.filter(|_| state.draw) else {
            continue;
        };
        state.draw = false;
        let (width, height) = (usize::try_from(size.0)?, usize::try_from(size.1)?);
        if buffers.is_empty() {
            for _ in 0..3 {
                buffers.push(shared(&shm, size, size.0 * 4, Format::Xrgb8888, &qh)?);
            }
        }
        let elapsed = whole((now() - f64::from_bits(start.load(Ordering::Relaxed))).max(0.0));
        let mut picture = [0x2a, 0x1f, 0x1d, 0xff].repeat(width * height);
        if bars {
            for bit in 0..BITS {
                let on = elapsed >> (BITS - 1 - bit) & 1 == 1;
                for y in 0..BARS {
                    for x in bit * width / BITS..(bit + 1) * width / BITS {
                        if let Some(pixel) = picture.as_chunks_mut::<4>().0.get_mut(y * width + x) {
                            *pixel = if on { [0xff; 4] } else { [0, 0, 0, 0xff] };
                        }
                    }
                }
            }
        }
        let text = format!("{}.{:03}", elapsed / 1000, elapsed % 1000);
        write_text(&mut picture, (width, height), &text, font, &mut context);
        let (file, buffer) = buffers.get(turn % 3).ok_or("no buffer")?;
        turn += 1;
        file.write_all_at(&picture, 0)?;
        surface.attach(Some(buffer), 0, 0);
        surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        surface.frame(&qh, ());
        surface.commit();
        queue.flush()?;
    }
    Ok(())
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
fn write_text(picture: &mut [u8], size: (usize, usize), text: &str, font: FontRef, context: &mut ScaleContext) {
    let height = size.1 as f32 * 0.42;
    let metrics = font.glyph_metrics(&[]).scale(height);
    let advance = metrics.advance_width(font.charmap().map('0'));
    let mut scaler = context.builder(font).size(height).hint(true).build();
    let mut left = (size.0 as f32 - advance * text.chars().count() as f32) / 2.0;
    let baseline = size.1 as f32 * 0.62;
    for c in text.chars() {
        let glyph = Render::new(&[Source::Outline]).render(&mut scaler, font.charmap().map(c));
        if let Some(glyph) = glyph {
            let row = usize::try_from(glyph.placement.width).unwrap_or(1).max(1);
            for (index, coverage) in glyph.data.iter().enumerate() {
                let x = left as i64 + i64::from(glyph.placement.left) + (index % row) as i64;
                let y = baseline as i64 - i64::from(glyph.placement.top) + (index / row) as i64;
                let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
                    continue;
                };
                if x < size.0
                    && let Some([b, g, r, _]) = picture.as_chunks_mut::<4>().0.get_mut(y * size.0 + x)
                {
                    for channel in [b, g, r] {
                        *channel = (*channel).max(*coverage);
                    }
                }
            }
        }
        left += advance;
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_output::Event::Name { name } if name == state.wanted) {
            state.output = Some(output.clone());
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    #[allow(clippy::cast_precision_loss)]
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => state.buffer = Some((format, width, height, stride)),
            zwlr_screencopy_frame_v1::Event::Ready {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let seconds = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
                state.ready = Some(seconds as f64 * 1e3 + f64::from(tv_nsec) / 1e6);
            }
            zwlr_screencopy_frame_v1::Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        shell: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        window: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            window.ack_configure(serial);
            state.size.get_or_insert((560, 240));
            state.draw = true;
        }
    }
}

impl Dispatch<XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, xdg_toplevel::Event::Close) {
            state.closed = true;
        }
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(state: &mut Self, _: &WlCallback, _: wl_callback::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        state.draw = true;
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ZwlrScreencopyManagerV1);
delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore WlSurface);
