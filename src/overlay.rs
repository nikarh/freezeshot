//! The frozen screen with the selection on it.
//!
//! Each screen gets a layer surface with its captured frame, and the film and the outline over it are subsurfaces of
//! one pixel that the compositor scales, so dragging never touches the frame. The windows and the captures are asked
//! for at once.
//!
//! What takes long is memory: the kernel clears it, and the GPU maps it when it first writes there. So a frame's memory
//! is kept for the next one, and `warm` gets it ready ahead of the first.

use std::{
    error::Error,
    io::ErrorKind,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::FileExt,
    },
    thread,
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop, event_created_child,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_keyboard::{self, KeyState, WlKeyboard},
        wl_output::{self, Transform, WlOutput},
        wl_pointer::{self, ButtonState, WlPointer},
        wl_region::WlRegion,
        wl_registry::{self, WlRegistry},
        wl_seat::{self, Capability, WlSeat},
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::{
    ext::{
        image_capture_source::v1::client::{
            ext_image_capture_source_v1::ExtImageCaptureSourceV1,
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
            ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
    },
    wp::{
        alpha_modifier::v1::client::{
            wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1, wp_alpha_modifier_v1::WpAlphaModifierV1,
        },
        cursor_shape::v1::client::{
            wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
            wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
        },
        linux_dmabuf::zv1::client::{
            zwp_linux_buffer_params_v1::{self, Flags, ZwpLinuxBufferParamsV1},
            zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
        },
        pointer_constraints::zv1::client::{
            zwp_confined_pointer_v1::ZwpConfinedPointerV1,
            zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
        },
        relative_pointer::zv1::client::{
            zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
            zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
        },
        single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
        viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

use crate::{
    after::{self, Taken},
    card,
    config::{Corner, Preview},
    frame::{FORMATS, Frame, Picture},
    geometry::{Drag, Position, Rect, Scale, Size, upright},
    label::{self, LabelFont},
    memory::Memory,
};

/// White at a quarter, premultiplied
const FILM: u32 = 0x4040_4040;
/// Of the frozen screen: too little less than opaque to see, but the compositor goes on treating the windows behind it
/// as visible. Else they leave the screens one after the other as these freeze and thaw, and a window on two of them is
/// told the scale of the one that is left, and draws itself in it for a frame
const ALMOST_OPAQUE: u32 = u32::MAX - 0xffff;
const OUTLINE_WIDTH: i32 = 2;
const LABEL_HEIGHT: i32 = 24;
const LABEL_GAP: i32 = 8;
/// Showing the screens takes milliseconds. A compositor that doesn't by then won't
const PATIENCE: Duration = Duration::from_secs(3);
/// How long the other screens wait for one that has no frame, as when it is off
const GRACE: Duration = Duration::from_millis(50);

/// How long the preview takes to come and to go
const FADE: Duration = Duration::from_millis(150);

/// evdev's codes, the ones the compositor sends whatever the layout
const KEY_ESC: u32 = 1;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_RIGHTSHIFT: u32 = 54;
const KEY_SPACE: u32 = 57;
const BTN_LEFT: u32 = 0x110;

/// What not every compositor has
const NEEDED: [&str; 6] = [
    "ext_image_copy_capture_manager_v1",
    "ext_output_image_capture_source_manager_v1",
    "zwlr_layer_shell_v1",
    "wp_single_pixel_buffer_manager_v1",
    "wp_viewporter",
    "wp_cursor_shape_manager_v1",
];

struct Globals {
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    shm: WlShm,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    viewporter: WpViewporter,
    alpha: Option<WpAlphaModifierV1>,
    holder: Option<Holder>,
    cursor_shapes: WpCursorShapeManagerV1,
    shell: ZwlrLayerShellV1,
    sources: ExtOutputImageCaptureSourceManagerV1,
    captures: ExtImageCopyCaptureManagerV1,
    film: WlBuffer,
    black: WlBuffer,
    nothing: WlBuffer,
    nowhere: WlRegion,
}

/// A piece of the overlay: a surface that lets the pointer through
struct Piece {
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
}

impl Piece {
    fn new(globals: &Globals, parent: &WlSurface, qh: &QueueHandle<Overlay>) -> Self {
        let surface = globals.compositor.create_surface(qh, ());
        surface.set_input_region(Some(&globals.nowhere));
        Self {
            subsurface: globals.subcompositor.get_subsurface(&surface, parent, qh, ()),
            viewport: globals.viewporter.get_viewport(&surface, qh, ()),
            surface,
        }
    }

    /// Shows with the parent's next commit
    fn place(&self, buffer: &WlBuffer, rect: Rect) {
        if rect.is_empty() {
            self.surface.attach(None, 0, 0);
        } else {
            self.subsurface.set_position(rect.x, rect.y);
            self.viewport.set_destination(rect.width, rect.height);
            self.surface.attach(Some(buffer), 0, 0);
            self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        }
        self.surface.commit();
    }

    fn hide(&self) {
        self.surface.attach(None, 0, 0);
        self.surface.commit();
    }
}

struct Label {
    text: String,
    size: Size,
    buffer: WlBuffer,
}

/// What the screen is shown in
struct Window {
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    alpha: Option<WpAlphaModifierSurfaceV1>,
    logical: Option<Size>,
    /// The film, the outline and the label, once the screen is shown
    pieces: Option<([Piece; 4], [Piece; 4], Piece)>,
    label: Option<Label>,
    /// The compositor hasn't shown the last change yet
    drawing: bool,
    dirty: bool,
    nudge: Nudge,
}

/// An invisible window under all others that opens after the screen is shown. sway looks at what is under the pointer
/// when a window opens, but before it has its picture, so only the next one makes it notice the last. Without this, a
/// press would miss the screen until the pointer has moved
struct Nudge {
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    configured: bool,
    done: bool,
}

struct NudgeOf(usize);

struct OfPreview;

/// The last picture, in a corner of its screen
struct Shown {
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    alpha: Option<WpAlphaModifierSurfaceV1>,
    buffer: WlBuffer,
    logical: Size,
    /// Since when it is there, and going away
    since: Option<Instant>,
    leaving: Option<Instant>,
    lasts: Duration,
    click: String,
    taken: Taken,
}

/// A screenshot, and the screen it is of
pub struct Shot {
    pub picture: Picture,
    pub output_name: String,
    output: WlOutput,
    scale: f64,
}

/// An output whose changes make the spare memory useless
struct Watched;

struct Screen {
    /// Never used again, so late answers of the compositor find nothing
    id: usize,
    output: WlOutput,
    name: String,
    session: ExtImageCopyCaptureSessionV1,
    pixels: Size,
    format: Option<Format>,
    /// What the GPU can write in lines, if anything
    gpu_format: Option<Format>,
    transform: Transform,
    /// The compositor has said what it needs of a buffer
    asked: bool,
    memory: Option<Memory>,
    buffer: Option<WlBuffer>,
    captured: bool,
    gone: bool,
    /// None if the capture is only there to get the memory ready
    window: Option<Window>,
}

/// Memory that has been written to, with the compositor's buffer for it
struct Spare {
    pixels: Size,
    format: Format,
    memory: Memory,
    buffer: WlBuffer,
}

/// The pointer is held on the screen it is on until it is pushed this far against an edge, so the edge to the next screen
/// is as easy to hit as any other
const HOLD: f64 = 200.0;
/// A push that pauses this long begins again
const PUSH_PAUSE: Duration = Duration::from_millis(200);
/// How long the pointer has to get to the next screen before it is held on this one again
const PASSING: Duration = Duration::from_millis(50);

struct Holder {
    constraints: ZwpPointerConstraintsV1,
    relative: ZwpRelativePointerManagerV1,
}

/// How far the pointer was pushed against an edge
#[derive(Default)]
struct Push {
    far: f64,
    last: Option<Instant>,
}

enum Outcome {
    Cancelled,
    Selected(usize, Option<Rect>),
}

struct Overlay {
    globals: Globals,
    screens: Vec<Screen>,
    spares: Vec<Spare>,
    next_id: usize,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    hovered: Option<usize>,
    preview: Option<Shown>,
    /// The pointer is on the preview
    on_preview: bool,
    position: Position,
    /// The compositor's part of holding the pointer on a screen, and the screen
    held: Option<(usize, ZwpConfinedPointerV1)>,
    relative: Option<ZwpRelativePointerV1>,
    push: Push,
    /// The screen with the keyboard
    typing: Option<usize>,
    drag: Option<(usize, Drag)>,
    moving: bool,
    square: bool,
    font: Option<LabelFont>,
    outcome: Option<Outcome>,
    /// When the screens may be shown without the ones that have no frame yet
    deadline: Option<Instant>,
    /// Since when the spare memory may not fit the screens
    changed: Option<Instant>,
}

pub struct Freezer {
    connection: Connection,
    list: GlobalList,
    queue: EventQueue<Overlay>,
    overlay: Overlay,
}

impl Freezer {
    pub fn new() -> Result<Self, Box<dyn Error>> {
        let connection = Connection::connect_to_env()?;
        let (list, queue) = registry_queue_init::<Overlay>(&connection)?;
        let overlay = Overlay::new(&list, &queue.handle())?;
        Ok(Self {
            connection,
            list,
            queue,
            overlay,
        })
    }

    /// The names and versions of the outputs
    fn outputs(&self) -> Vec<(u32, u32)> {
        self.list.contents().with_list(|globals| {
            globals
                .iter()
                .filter(|global| global.interface == WlOutput::interface().name)
                .map(|global| (global.name, global.version))
                .collect()
        })
    }

    /// Gets the memory for the screens of now ready, by capturing them for nobody
    pub fn warm(&mut self) {
        let qh = self.queue.handle();
        self.overlay.clear(None);
        for spare in self.overlay.spares.drain(..) {
            spare.buffer.destroy();
        }
        self.overlay.changed = None;
        if self.overlay.font.is_none() {
            self.overlay.font = Some(LabelFont::load());
        }
        for (name, version) in self.outputs() {
            self.overlay.add_screen(self.list.registry(), name, version, false, &qh);
        }
    }

    /// Tells when the screens change, from now on
    pub fn watch(&mut self) {
        for (name, _) in self.outputs() {
            let _: WlOutput = self.list.registry().bind(name, 2, &self.queue.handle(), Watched);
        }
    }

    /// How long until `warm` is due: a while after the last change of the screens, as one rarely comes alone
    pub fn stale_in(&self) -> Option<Duration> {
        let changed = self.overlay.changed?;
        Some(Duration::from_secs(1).saturating_sub(changed.elapsed()))
    }

    /// Handles what the compositor sends, until there is something from `other` or the time is over
    pub fn wait(&mut self, other: Option<BorrowedFd>, timeout: Option<Duration>) -> Result<bool, Box<dyn Error>> {
        let qh = self.queue.handle();
        if self.queue.dispatch_pending(&mut self.overlay)? > 0 {
            self.overlay.capture(&qh)?;
            self.queue.flush()?;
            return Ok(false);
        }
        self.queue.flush()?;
        let Some(guard) = self.queue.prepare_read() else {
            return Ok(false);
        };
        let timeout = timeout.map(Timespec::try_from).transpose()?;
        let mut waiting = vec![PollFd::new(&self.connection, PollFlags::IN)];
        waiting.extend(other.map(|fd| PollFd::from_borrowed_fd(fd, PollFlags::IN)));
        match poll(&mut waiting, timeout.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        let mut ready = waiting.iter().map(|fd| !fd.revents().is_empty());
        let (compositor, other) = (ready.next() == Some(true), ready.next() == Some(true));
        drop(ready);
        if compositor {
            match guard.read() {
                // Another part of a message is still to come
                Err(WaylandError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {}
                read => drop(read?),
            }
            self.queue.dispatch_pending(&mut self.overlay)?;
            self.overlay.capture(&qh)?;
            self.queue.flush()?;
        } else {
            drop(guard);
        }
        Ok(other)
    }

    /// Freezes the screens, lets the user select, and makes the picture. Nothing if they changed their mind
    pub fn screenshot(&mut self) -> Result<Option<Shot>, Box<dyn Error>> {
        let result = self.select();
        // The screens are live again before the picture is made
        self.overlay.close();
        self.queue.roundtrip(&mut self.overlay)?;
        let picture = match result {
            Ok(Outcome::Selected(id, selection)) => self.overlay.picture(id, selection).map(Some),
            Ok(Outcome::Cancelled) => Ok(None),
            Err(error) => Err(error),
        };
        let kept = picture.as_ref().ok().and_then(Option::as_ref);
        self.overlay.clear(kept.map(|shot: &Shot| &shot.output));
        self.queue.flush()?;
        picture
    }

    /// Shows the picture in a corner of its screen
    pub fn preview(&mut self, shot: &Shot, style: &Preview, taken: Taken) -> Result<(), Box<dyn Error>> {
        self.overlay.show_preview(shot, style, taken, &self.queue.handle())?;
        Ok(self.queue.flush()?)
    }

    /// Lets go of what a shot kept
    pub fn forget(&mut self, shot: &Shot) -> Result<(), Box<dyn Error>> {
        if shot.output.version() >= 3 {
            shot.output.release();
        }
        Ok(self.queue.flush()?)
    }

    /// How long until the preview has to be looked after
    pub fn preview_due(&self) -> Option<Duration> {
        let shown = self.overlay.preview.as_ref()?;
        // A screen that is off tells nothing about its frames
        let end = shown
            .leaving
            .map(|leaving| leaving + 2 * FADE)
            .or_else(|| Some(shown.since? + shown.lasts))?;
        Some(end.saturating_duration_since(Instant::now()))
    }

    /// Takes the preview away once its time is over
    pub fn look_after_preview(&mut self) {
        if self.preview_due() != Some(Duration::ZERO) {
            return;
        }
        let qh = self.queue.handle();
        match &mut self.overlay.preview {
            Some(shown) if shown.leaving.is_none() && shown.alpha.is_some() => {
                shown.leaving = Some(Instant::now());
                shown.fade(&qh);
            }
            _ => self.overlay.close_preview(),
        }
    }

    fn select(&mut self) -> Result<Outcome, Box<dyn Error>> {
        let qh = self.queue.handle();
        self.overlay.clear(None);
        // Before the frames are asked for, so it is on none of them
        self.overlay.close_preview();
        self.overlay.outcome = None;
        self.overlay.deadline = None;
        for (name, version) in self.outputs() {
            self.overlay.add_screen(self.list.registry(), name, version, true, &qh);
        }
        if self.overlay.screens.is_empty() {
            return Err("there are no screens".into());
        }

        let start = Instant::now();
        loop {
            let timeout = if self.overlay.is_shown() {
                None
            } else if start.elapsed() > PATIENCE {
                return Err("the compositor shows no frozen screen".into());
            } else {
                Some(Duration::from_millis(10))
            };
            self.wait(None, timeout)?;
            self.overlay.show(&qh);
            self.overlay.redraw(&qh)?;
            if let Some(outcome) = self.overlay.outcome.take() {
                return Ok(outcome);
            }
        }
    }
}

fn shared(shm: &WlShm, memory: &Memory, size: Size, format: Format, qh: &QueueHandle<Overlay>) -> WlBuffer {
    let pool = shm.create_pool(memory.file.as_fd(), memory.stride * size.1, qh, ());
    let buffer = pool.create_buffer(0, size.0, size.1, memory.stride, format, qh, ());
    pool.destroy();
    buffer
}

/// DRM's name of a format. The two oldest have other numbers in `wl_shm`
fn fourcc(format: Format) -> u32 {
    match format {
        Format::Argb8888 => u32::from_le_bytes(*b"AR24"),
        Format::Xrgb8888 => u32::from_le_bytes(*b"XR24"),
        other => other.into(),
    }
}

/// The better one of the formats the picture can be read from
fn better(known: Option<Format>, offered: Format) -> Option<Format> {
    let rank = |format| FORMATS.iter().position(|f| *f == format);
    match (known.and_then(rank), rank(offered)) {
        (Some(old), Some(new)) if new < old => Some(offered),
        (None, Some(_)) => Some(offered),
        _ => known,
    }
}

/// Leaves nothing to see of a surface that is about to go. Hyprland fades out what was on it last, and the preview of one
/// screenshot would be on the next
fn empty(surface: &WlSurface, viewport: &WpViewport, nothing: &WlBuffer) {
    viewport.set_source(-1.0, -1.0, -1.0, -1.0);
    surface.attach(Some(nothing), 0, 0);
    surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
    surface.commit();
}

impl Shown {
    /// The next step of coming or going. Whether there is another one
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn fade(&self, qh: &QueueHandle<Overlay>) -> bool {
        let Some(alpha) = &self.alpha else {
            return false;
        };
        let passed = |since: Instant| (since.elapsed().as_secs_f64() / FADE.as_secs_f64()).min(1.0);
        let (opacity, more) = match (self.leaving, self.since) {
            (Some(leaving), _) => (1.0 - passed(leaving), passed(leaving) < 1.0),
            (None, Some(since)) => (passed(since), passed(since) < 1.0),
            (None, None) => (0.0, true),
        };
        alpha.set_multiplier((opacity * f64::from(u32::MAX)) as u32);
        if more {
            self.surface.frame(qh, OfPreview);
        }
        self.surface.commit();
        more
    }
}

impl Window {
    fn new(globals: &Globals, output: &WlOutput, id: usize, qh: &QueueHandle<Overlay>) -> Self {
        let surface = globals.compositor.create_surface(qh, ());
        let viewport = globals.viewporter.get_viewport(&surface, qh, ());
        let alpha = globals.alpha.as_ref().map(|alpha| alpha.get_surface(&surface, qh, ()));
        if let Some(alpha) = &alpha {
            alpha.set_multiplier(ALMOST_OPAQUE);
        }
        let layer =
            globals
                .shell
                .get_layer_surface(&surface, Some(output), Layer::Overlay, "freezeshot".into(), qh, id);
        layer.set_anchor(Anchor::all());
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        surface.commit();

        let nudge = globals.compositor.create_surface(qh, ());
        nudge.set_input_region(Some(&globals.nowhere));
        let nudge_layer = globals.shell.get_layer_surface(
            &nudge,
            Some(output),
            Layer::Bottom,
            "freezeshot-nudge".into(),
            qh,
            NudgeOf(id),
        );
        nudge_layer.set_size(1, 1);
        nudge_layer.set_exclusive_zone(-1);
        nudge.commit();
        Self {
            surface,
            layer,
            viewport,
            alpha,
            logical: None,
            pieces: None,
            label: None,
            drawing: false,
            dirty: false,
            nudge: Nudge {
                surface: nudge,
                layer: nudge_layer,
                configured: false,
                done: false,
            },
        }
    }

    fn close(&self, nothing: &WlBuffer) {
        self.nudge.layer.destroy();
        self.nudge.surface.destroy();
        if let Some((film, outline, label)) = &self.pieces {
            for piece in film.iter().chain(outline).chain([label]) {
                piece.viewport.destroy();
                piece.subsurface.destroy();
                piece.surface.destroy();
            }
            empty(&self.surface, &self.viewport, nothing);
        }
        self.layer.destroy();
        if let Some(label) = &self.label {
            label.buffer.destroy();
        }
        self.viewport.destroy();
        if let Some(alpha) = &self.alpha {
            alpha.destroy();
        }
        self.surface.destroy();
    }

    /// The film over all but the selection, its outline and its size
    fn draw(
        &mut self,
        id: usize,
        logical: Size,
        scale: Scale,
        selection: Option<Rect>,
        font: Option<&LabelFont>,
        globals: &Globals,
        qh: &QueueHandle<Overlay>,
    ) -> Result<(), Box<dyn Error>> {
        let Some((film, outline, label)) = &self.pieces else {
            return Ok(());
        };
        if let Some(rect) = selection {
            for (piece, rect) in film.iter().zip(rect.around(logical)) {
                piece.place(&globals.film, rect);
            }
            for (piece, rect) in outline.iter().zip(rect.outline(OUTLINE_WIDTH, logical)) {
                piece.place(&globals.black, rect);
            }
            if let Some(font) = font.and_then(LabelFont::get) {
                let pixels = scale.pixels(rect);
                let text = format!("{} × {}", pixels.width, pixels.height);
                if self.label.as_ref().is_none_or(|label| label.text != text) {
                    let (size, image) = label::draw(font, &text, scale.apply(LABEL_HEIGHT));
                    let memory = Memory::new(size)?;
                    memory.file.write_all_at(&image, 0)?;
                    let buffer = shared(&globals.shm, &memory, size, Format::Argb8888, qh);
                    if let Some(old) = self.label.replace(Label { text, size, buffer }) {
                        old.buffer.destroy();
                    }
                }
                if let Some(Label { size, buffer, .. }) = &self.label {
                    let width = LABEL_HEIGHT * size.0 / size.1.max(1);
                    label.place(buffer, label_place(rect, (width, LABEL_HEIGHT), logical));
                }
            }
        } else {
            let [all, rest @ ..] = film;
            all.place(&globals.film, Rect::whole(logical));
            for piece in rest.iter().chain(outline).chain([label]) {
                piece.hide();
            }
        }
        self.surface.frame(qh, id);
        self.surface.commit();
        self.drawing = true;
        self.dirty = false;
        Ok(())
    }
}

/// Below the selection's right corner, or inside it where there is no room
fn label_place(selection: Rect, label: Size, screen: Size) -> Rect {
    let below = selection.y + selection.height + LABEL_GAP;
    let y = if below + label.1 <= screen.1 {
        below
    } else {
        (selection.y + selection.height - LABEL_GAP).min(screen.1) - label.1
    };
    Rect {
        x: (selection.x + selection.width - label.0).max(0),
        y: y.max(0),
        width: label.0,
        height: label.1,
    }
}

impl Screen {
    fn scale(&self) -> Option<Scale> {
        let logical = self.window.as_ref()?.logical?;
        Some(Scale::new(logical, upright(self.pixels, self.transform)))
    }

    /// Asks for the frame, into the buffer
    fn capture(&mut self, buffer: WlBuffer, qh: &QueueHandle<Overlay>) {
        let frame = self.session.create_frame(qh, self.id);
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, self.pixels.0, self.pixels.1);
        frame.capture();
        self.buffer = Some(buffer);
    }

    /// Through the CPU, which every compositor can do
    fn capture_shared(&mut self, shm: &WlShm, qh: &QueueHandle<Overlay>) -> Result<(), Box<dyn Error>> {
        self.gpu_format = None;
        let memory = Memory::new(self.pixels)?;
        let format = self.format.ok_or("the compositor offers no format I know")?;
        let buffer = shared(shm, &memory, self.pixels, format, qh);
        self.memory = Some(memory);
        self.capture(buffer, qh);
        Ok(())
    }

    fn show(&mut self, globals: &Globals, qh: &QueueHandle<Overlay>) {
        let (Some(scale), Some(buffer)) = (self.scale(), &self.buffer) else {
            return;
        };
        let Some(window) = self.window.as_mut().filter(|window| window.pieces.is_none()) else {
            return;
        };
        let Some(logical) = window.logical.filter(|_| self.captured) else {
            return;
        };
        let shown = scale.shown();
        window.surface.set_buffer_transform(self.transform);
        window
            .viewport
            .set_source(0.0, 0.0, f64::from(shown.0), f64::from(shown.1));
        window.viewport.set_destination(logical.0, logical.1);
        window.surface.attach(Some(buffer), 0, 0);
        window.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        let piece = || Piece::new(globals, &window.surface, qh);
        window.pieces = Some((
            [piece(), piece(), piece(), piece()],
            [piece(), piece(), piece(), piece()],
            piece(),
        ));
        window.dirty = true;
    }
}

impl Overlay {
    fn new(list: &GlobalList, qh: &QueueHandle<Self>) -> Result<Self, Box<dyn Error>> {
        let missing: Vec<_> = list.contents().with_list(|globals| {
            NEEDED
                .into_iter()
                .filter(|needed| !globals.iter().any(|global| global.interface == *needed))
                .collect()
        });
        if !missing.is_empty() {
            return Err(format!("the compositor doesn't have {}", missing.join(", ")).into());
        }
        let compositor: WlCompositor = list.bind(qh, 4..=6, ())?;
        let pixels: WpSinglePixelBufferManagerV1 = list.bind(qh, 1..=1, ())?;
        let globals = Globals {
            subcompositor: list.bind(qh, 1..=1, ())?,
            shm: list.bind(qh, 1..=1, ())?,
            dmabuf: list.bind(qh, 2..=3, ()).ok(),
            viewporter: list.bind(qh, 1..=1, ())?,
            alpha: list.bind(qh, 1..=1, ()).ok(),
            // Without the pushes the pointer would never get away
            holder: list
                .bind(qh, 1..=1, ())
                .and_then(|constraints| {
                    Ok(Holder {
                        constraints,
                        relative: list.bind(qh, 1..=1, ())?,
                    })
                })
                .ok(),
            cursor_shapes: list.bind(qh, 1..=1, ())?,
            shell: list.bind(qh, 1..=4, ())?,
            sources: list.bind(qh, 1..=1, ())?,
            captures: list.bind(qh, 1..=1, ())?,
            film: pixels.create_u32_rgba_buffer(FILM, FILM, FILM, FILM, qh, ()),
            black: pixels.create_u32_rgba_buffer(0, 0, 0, u32::MAX, qh, ()),
            nothing: pixels.create_u32_rgba_buffer(0, 0, 0, 0, qh, ()),
            nowhere: compositor.create_region(qh, ()),
            compositor,
        };
        let _: WlSeat = list.bind(qh, 1..=5, ())?;
        Ok(Self {
            globals,
            screens: Vec::new(),
            spares: Vec::new(),
            next_id: 0,
            pointer: None,
            keyboard: None,
            hovered: None,
            preview: None,
            on_preview: false,
            position: (0.0, 0.0),
            held: None,
            relative: None,
            push: Push::default(),
            typing: None,
            drag: None,
            moving: false,
            square: false,
            font: None,
            outcome: None,
            deadline: None,
            changed: None,
        })
    }

    fn add_screen(&mut self, registry: &WlRegistry, name: u32, version: u32, shown: bool, qh: &QueueHandle<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        let output: WlOutput = registry.bind(name, version.min(4), qh, id);
        let source = self.globals.sources.create_source(&output, qh, ());
        let session = self.globals.captures.create_session(&source, Options::empty(), qh, id);
        source.destroy();
        self.screens.push(Screen {
            id,
            session,
            pixels: (0, 0),
            format: None,
            gpu_format: None,
            transform: Transform::Normal,
            asked: false,
            memory: None,
            buffer: None,
            captured: false,
            gone: false,
            window: shown.then(|| Window::new(&self.globals, &output, id, qh)),
            name: String::new(),
            output,
        });
    }

    fn screen(&mut self, id: usize) -> Option<&mut Screen> {
        self.screens.iter_mut().find(|screen| screen.id == id)
    }

    /// Takes the windows away
    fn close(&mut self) {
        for window in self.screens.iter().filter_map(|screen| screen.window.as_ref()) {
            window.close(&self.globals.nothing);
        }
        self.let_go();
        self.typing = None;
        self.drag = None;
        self.hovered = None;
        self.moving = false;
        self.square = false;
    }

    /// Forgets the screens, and keeps their memory. `kept` is the output that a shot still needs
    fn clear(&mut self, kept: Option<&WlOutput>) {
        for screen in self.screens.drain(..) {
            screen.session.destroy();
            if screen.output.version() >= 3 && kept != Some(&screen.output) {
                screen.output.release();
            }
            match (screen.memory, screen.buffer, screen.gpu_format) {
                (Some(memory), Some(buffer), Some(format)) if screen.captured => self.spares.push(Spare {
                    pixels: screen.pixels,
                    format,
                    memory,
                    buffer,
                }),
                (_, Some(buffer), _) => buffer.destroy(),
                _ => {}
            }
        }
    }

    fn picture(&self, id: usize, selection: Option<Rect>) -> Result<Shot, Box<dyn Error>> {
        let screen = self
            .screens
            .iter()
            .find(|screen| screen.id == id)
            .ok_or("no such screen")?;
        let scale = screen.scale().ok_or("the screen has no size")?;
        let frame = Frame {
            memory: screen.memory.as_ref().ok_or("the screen has no frame")?,
            size: screen.pixels,
            format: screen.gpu_format.or(screen.format).ok_or("the frame has no format")?,
            transform: screen.transform,
        };
        Ok(Shot {
            picture: frame.cut(selection.map_or_else(|| Rect::whole(frame.upright()), |rect| scale.pixels(rect)))?,
            output_name: screen.name.clone(),
            output: screen.output.clone(),
            scale: scale.factor(),
        })
    }

    fn show_preview(
        &mut self,
        shot: &Shot,
        style: &Preview,
        taken: Taken,
        qh: &QueueHandle<Self>,
    ) -> Result<(), Box<dyn Error>> {
        self.close_preview();
        let card = card::draw(&shot.picture, style, shot.scale);
        let memory = Memory::new(card.size)?;
        memory.file.write_all_at(&card.pixels, 0)?;
        let globals = &self.globals;
        let buffer = shared(&globals.shm, &memory, card.size, Format::Argb8888, qh);

        let surface = globals.compositor.create_surface(qh, ());
        let input = globals.compositor.create_region(qh, ());
        input.add(card.solid.x, card.solid.y, card.solid.width, card.solid.height);
        surface.set_input_region(Some(&input));
        input.destroy();
        let viewport = globals.viewporter.get_viewport(&surface, qh, ());
        let alpha = globals.alpha.as_ref().map(|alpha| alpha.get_surface(&surface, qh, ()));
        let layer = globals.shell.get_layer_surface(
            &surface,
            Some(&shot.output),
            Layer::Overlay,
            "freezeshot-preview".into(),
            qh,
            OfPreview,
        );
        layer.set_size(card.logical.0.unsigned_abs(), card.logical.1.unsigned_abs());
        layer.set_anchor(match style.corner {
            Corner::TopLeft => Anchor::Top | Anchor::Left,
            Corner::TopRight => Anchor::Top | Anchor::Right,
            Corner::BottomLeft => Anchor::Bottom | Anchor::Left,
            Corner::BottomRight => Anchor::Bottom | Anchor::Right,
        });
        let margin = i32::from(style.margin) - card.shadow;
        layer.set_margin(margin, margin, margin, margin);
        surface.commit();
        self.preview = Some(Shown {
            surface,
            layer,
            viewport,
            alpha,
            buffer,
            logical: card.logical,
            since: None,
            leaving: None,
            lasts: Duration::from_secs_f64(style.seconds),
            click: style.click.clone(),
            taken,
        });
        Ok(())
    }

    fn close_preview(&mut self) {
        self.on_preview = false;
        if let Some(shown) = self.preview.take() {
            if shown.since.is_some() {
                empty(&shown.surface, &shown.viewport, &self.globals.nothing);
            }
            shown.layer.destroy();
            shown.viewport.destroy();
            if let Some(alpha) = &shown.alpha {
                alpha.destroy();
            }
            shown.surface.destroy();
            shown.buffer.destroy();
        }
    }

    /// Asks for the frames of the screens whose needs are known by now
    fn capture(&mut self, qh: &QueueHandle<Self>) -> Result<(), Box<dyn Error>> {
        let globals = &self.globals;
        let spares = &mut self.spares;
        let mut asked = Vec::new();
        for screen in &mut self.screens {
            if !screen.asked || screen.memory.is_some() || screen.gone {
                continue;
            }
            let spare = spares
                .iter()
                .position(|spare| spare.pixels == screen.pixels && Some(spare.format) == screen.gpu_format);
            if let Some(index) = spare {
                let spare = spares.swap_remove(index);
                screen.memory = Some(spare.memory);
                screen.capture(spare.buffer, qh);
            } else {
                asked.push(screen);
            }
        }

        // The kernel clears the memory first, milliseconds for each screen, so all at once
        thread::scope(|scope| {
            for screen in &mut asked {
                if globals.dmabuf.is_some() && screen.gpu_format.is_some() {
                    scope.spawn(|| screen.memory = Memory::for_gpu(screen.pixels).ok());
                }
            }
        });

        for screen in asked {
            let gpu = screen.memory.as_ref().and_then(|memory| {
                Some((
                    globals.dmabuf.as_ref()?,
                    memory.dmabuf.as_ref()?,
                    memory.stride,
                    screen.gpu_format?,
                ))
            });
            if let Some((dmabuf, fd, stride, format)) = gpu {
                let params = dmabuf.create_params(qh, screen.id);
                params.add(fd.as_fd(), 0, 0, u32::try_from(stride)?, 0, 0);
                params.create(screen.pixels.0, screen.pixels.1, fourcc(format), Flags::empty());
            } else {
                screen.capture_shared(&globals.shm, qh)?;
            }
        }
        Ok(())
    }

    /// The GPU doesn't take the buffer
    fn without_gpu(&mut self, id: usize, qh: &QueueHandle<Self>) {
        let shm = self.globals.shm.clone();
        let captured = self.screen(id).map(|screen| screen.capture_shared(&shm, qh));
        if matches!(captured, Some(Err(_))) {
            self.lost(id);
        }
    }

    fn is_shown(&self) -> bool {
        self.screens
            .iter()
            .filter(|screen| !screen.gone)
            .all(|screen| screen.window.as_ref().is_some_and(|window| window.pieces.is_some()))
    }

    /// Shows the screens once all have their frames: the first one to show takes the focus, and a menu on another
    /// would close before it is captured
    fn show(&mut self, qh: &QueueHandle<Self>) {
        let mut screens = self.screens.iter().filter(|screen| !screen.gone);
        let late = self.deadline.is_some_and(|deadline| Instant::now() >= deadline);
        if late || screens.all(|screen| screen.captured) {
            for screen in &mut self.screens {
                screen.show(&self.globals, qh);
            }
        }
    }

    /// What is selected on a screen now
    fn selection(&self, id: usize) -> Option<Rect> {
        let (_, drag) = self.drag.filter(|(screen, _)| *screen == id)?;
        let rect = drag.rect(self.square, self.logical(id)?);
        (!rect.is_click()).then_some(rect)
    }

    fn screen_of(&self, surface: &WlSurface) -> Option<usize> {
        self.screens
            .iter()
            .find(|screen| screen.window.as_ref().is_some_and(|window| window.surface == *surface))
            .map(|screen| screen.id)
    }

    fn logical(&self, id: usize) -> Option<Size> {
        let screen = self.screens.iter().find(|screen| screen.id == id)?;
        screen.window.as_ref()?.logical
    }

    /// Once per frame of the compositor, however often the pointer moves
    fn redraw(&mut self, qh: &QueueHandle<Self>) -> Result<(), Box<dyn Error>> {
        for index in 0..self.screens.len() {
            let Some(id) = self.screens.get(index).map(|screen| screen.id) else {
                continue;
            };
            let selection = self.selection(id);
            let Some(screen) = self.screens.get_mut(index).filter(|screen| !screen.gone) else {
                continue;
            };
            let (Some(scale), Some(window)) = (screen.scale(), &mut screen.window) else {
                continue;
            };
            let Some(logical) = window.logical else {
                continue;
            };
            if window.dirty && !window.drawing {
                window.draw(id, logical, scale, selection, self.font.as_ref(), &self.globals, qh)?;
            }
            let nudge = &mut window.nudge;
            if window.pieces.is_some() && nudge.configured && !nudge.done {
                nudge.surface.attach(Some(&self.globals.nothing), 0, 0);
                nudge.surface.commit();
                nudge.done = true;
            }
        }
        Ok(())
    }

    fn mark_dirty(&mut self) {
        let window = self
            .drag
            .map(|(screen, _)| screen)
            .and_then(|id| self.screen(id)?.window.as_mut());
        if let Some(window) = window {
            window.dirty = true;
        }
    }

    /// A drag stays on the screen it began on, so its edges are easy to hit
    fn moved(&mut self, x: f64, y: f64) {
        let on = self.drag.map(|(screen, _)| screen).or(self.hovered);
        let Some(size) = on.and_then(|id| self.logical(id)) else {
            return;
        };
        let within = |value: f64, size: i32| value.clamp(0.0, f64::from((size - 1).max(0)));
        self.position = (within(x, size.0), within(y, size.1));
        if let Some((_, drag)) = &mut self.drag {
            drag.follow(self.position, self.moving, self.square, size);
        }
        self.mark_dirty();
    }

    /// Holds the pointer on the screen it is on
    fn hold(&mut self, qh: &QueueHandle<Self>) {
        self.push = Push::default();
        let (Some(id), Some(pointer)) = (self.hovered, &self.pointer) else {
            return;
        };
        if self.held.as_ref().is_some_and(|(screen, _)| *screen == id) {
            return;
        }
        if let Some((_, held)) = self.held.take() {
            held.destroy();
        }
        let window = self
            .screens
            .iter()
            .find(|screen| screen.id == id)
            .and_then(|screen| screen.window.as_ref());
        if let (Some(window), Some(holder)) = (window, &self.globals.holder) {
            // Most compositors only hold it where the keyboard is. Asked for it again, sway moves the keyboard here
            if self.typing != Some(id) {
                window
                    .layer
                    .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                window.surface.commit();
            }
            let held = holder
                .constraints
                .confine_pointer(&window.surface, pointer, None, Lifetime::Persistent, qh, ());
            self.held = Some((id, held));
        }
    }

    fn let_go(&mut self) {
        self.push = Push::default();
        if let Some((_, held)) = self.held.take() {
            held.destroy();
        }
    }

    /// How far the mouse went, whether the pointer did or not. It comes before the pointer's own move
    fn pushed(&mut self, dx: f64, dy: f64) {
        let Some(size) = self.held.as_ref().and_then(|(id, _)| self.logical(*id)) else {
            return;
        };
        let against = |at: f64, by: f64, size: i32| {
            if (at < 1.0 && by < 0.0) || (at >= f64::from(size - 1) && by > 0.0) {
                by.abs()
            } else {
                0.0
            }
        };
        let far = against(self.position.0, dx, size.0).max(against(self.position.1, dy, size.1));
        if self.push.last.is_none_or(|last| last.elapsed() > PUSH_PAUSE) || far == 0.0 {
            self.push.far = 0.0;
        }
        self.push.far += far;
        self.push.last = Some(Instant::now());
        if self.push.far > HOLD && self.drag.is_none() {
            self.let_go();
            self.push.last = Some(Instant::now());
        }
    }

    /// Runs the command for it, and takes it away
    fn preview_clicked(&mut self) {
        if let Some(shown) = &self.preview
            && !shown.click.is_empty()
        {
            crate::complain(after::run(&shown.click, &shown.taken));
        }
        self.close_preview();
    }

    fn released(&mut self) {
        let Some((screen, _)) = self.drag else {
            return;
        };
        self.outcome = Some(Outcome::Selected(screen, self.selection(screen)));
    }

    /// The compositor took a screen away: unplugged, for example
    fn lost(&mut self, id: usize) {
        if let Some(screen) = self.screen(id) {
            screen.gone = true;
        }
        if self.screens.iter().all(|screen| screen.gone) || self.drag.is_some_and(|(screen, _)| screen == id) {
            self.outcome = Some(Outcome::Cancelled);
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for Overlay {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        &id: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                let Some(window) = state.screen(id).and_then(|screen| screen.window.as_mut()) else {
                    return;
                };
                layer.ack_configure(serial);
                let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
                    return;
                };
                if window.pieces.is_some() && window.logical != Some((width, height)) {
                    // The screen has another size now, what is on it doesn't fit
                    state.outcome = Some(Outcome::Cancelled);
                    return;
                }
                window.logical = Some((width, height));
            }
            zwlr_layer_surface_v1::Event::Closed => state.lost(id),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, OfPreview> for Overlay {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &OfPreview,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let Some(shown) = state.preview.as_mut().filter(|shown| shown.layer == *layer) else {
            return;
        };
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, .. } => {
                layer.ack_configure(serial);
                if shown.since.is_none() {
                    shown.viewport.set_destination(shown.logical.0, shown.logical.1);
                    shown.surface.attach(Some(&shown.buffer), 0, 0);
                    shown.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
                    shown.since = Some(Instant::now());
                }
                if !shown.fade(qh) {
                    shown.surface.commit();
                }
            }
            zwlr_layer_surface_v1::Event::Closed => state.close_preview(),
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, OfPreview> for Overlay {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        _: &OfPreview,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let Some(shown) = &state.preview
            && !shown.fade(qh)
            && shown.leaving.is_some()
        {
            state.close_preview();
        }
    }
}

impl Dispatch<WlOutput, usize> for Overlay {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        &id: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(screen) = state.screen(id)
        {
            screen.name = name;
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, NudgeOf> for Overlay {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        &NudgeOf(id): &NudgeOf,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event
            && let Some(window) = state.screen(id).and_then(|screen| screen.window.as_mut())
        {
            layer.ack_configure(serial);
            window.nudge.configured = true;
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, usize> for Overlay {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        &id: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        let Some(screen) = state.screen(id) else {
            return;
        };
        match event {
            Event::BufferSize { width, height } if !screen.asked => {
                if let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) {
                    screen.pixels = (width, height);
                }
            }
            Event::ShmFormat {
                format: WEnum::Value(format),
            } if !screen.asked => screen.format = better(screen.format, format),
            Event::DmabufFormat { format, modifiers } if !screen.asked => {
                let linear = modifiers.as_chunks::<8>().0.contains(&[0; 8]);
                let format = FORMATS.into_iter().find(|known| fourcc(*known) == format);
                if let (true, Some(format)) = (linear, format) {
                    screen.gpu_format = better(screen.gpu_format, format);
                }
            }
            Event::Done => screen.asked = true,
            Event::Stopped if !screen.captured => state.lost(id),
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, usize> for Overlay {
    fn event(
        state: &mut Self,
        frame: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        &id: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        match event {
            Event::Transform {
                transform: WEnum::Value(transform),
            } => {
                if let Some(screen) = state.screen(id) {
                    screen.transform = transform;
                }
            }
            Event::Ready => {
                frame.destroy();
                let Some(screen) = state.screen(id) else {
                    return;
                };
                screen.captured = true;
                if screen.window.is_some() {
                    state.deadline.get_or_insert_with(|| Instant::now() + GRACE);
                    state.font.get_or_insert_with(LabelFont::load);
                } else if state.screens.iter().all(|screen| screen.captured || screen.gone) {
                    // All of it is ready. A capture that goes on would keep windows from being shown without a copy
                    state.clear(None);
                }
            }
            Event::Failed { .. } => {
                frame.destroy();
                if state.screen(id).is_some_and(|screen| screen.gpu_format.is_some()) {
                    state.without_gpu(id, qh);
                } else {
                    state.lost(id);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, usize> for Overlay {
    fn event(
        state: &mut Self,
        params: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        &id: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        params.destroy();
        match event {
            zwp_linux_buffer_params_v1::Event::Created { buffer } => match state.screen(id) {
                Some(screen) => screen.capture(buffer, qh),
                None => buffer.destroy(),
            },
            _ => state.without_gpu(id, qh),
        }
    }

    event_created_child!(Overlay, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (WlBuffer, ()),
    ]);
}

impl Dispatch<WlCallback, usize> for Overlay {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        &id: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(window) = state.screen(id).and_then(|screen| screen.window.as_mut()) {
            window.drawing = false;
        }
    }
}

impl Dispatch<WlOutput, Watched> for Overlay {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        _: &Watched,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Also once for the mode it has, which gets the memory ready the first time
        if matches!(event, wl_output::Event::Mode { .. }) {
            state.changed = Some(Instant::now());
        }
    }
}

impl Dispatch<WlSeat, ()> for Overlay {
    fn event(state: &mut Self, seat: &WlSeat, event: wl_seat::Event, (): &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        // With the last keyboard or mouse gone its object stays silent, also once there is one again
        if !capabilities.contains(Capability::Pointer) {
            state.pointer = None;
            if let Some(relative) = state.relative.take() {
                relative.destroy();
            }
        } else if state.pointer.is_none() {
            let pointer = seat.get_pointer(qh, ());
            state.relative = state
                .globals
                .holder
                .as_ref()
                .map(|holder| holder.relative.get_relative_pointer(&pointer, qh, ()));
            state.pointer = Some(pointer);
        }
        if !capabilities.contains(Capability::Keyboard) {
            state.keyboard = None;
        } else if state.keyboard.is_none() {
            state.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }
}

impl Dispatch<WlPointer, ()> for Overlay {
    fn event(
        state: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                state.on_preview = state.preview.as_ref().is_some_and(|shown| shown.surface == surface);
                let device = state.globals.cursor_shapes.get_pointer(pointer, qh, ());
                device.set_shape(
                    serial,
                    if state.on_preview {
                        Shape::Pointer
                    } else {
                        Shape::Crosshair
                    },
                );
                device.destroy();
                state.hovered = state.screen_of(&surface);
                if state.drag.is_none_or(|(screen, _)| Some(screen) == state.hovered) {
                    state.moved(surface_x, surface_y);
                    state.hold(qh);
                }
            }
            wl_pointer::Event::Motion {
                surface_x, surface_y, ..
            } if state.drag.is_none_or(|(screen, _)| Some(screen) == state.hovered) => {
                state.moved(surface_x, surface_y);
                // It was pushed against an edge without a screen behind it
                if state.held.is_none() && state.push.last.is_none_or(|last| last.elapsed() > PASSING) {
                    state.hold(qh);
                }
            }
            wl_pointer::Event::Button {
                button: BTN_LEFT,
                state: WEnum::Value(button),
                ..
            } => {
                if state.on_preview {
                    if button == ButtonState::Released {
                        state.preview_clicked();
                    }
                } else if button == ButtonState::Released {
                    state.released();
                } else if let Some(screen) = state.hovered {
                    state.drag = Some((screen, Drag::new(state.position)));
                    state.hold(qh);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for Overlay {
    fn event(
        state: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            state.pushed(dx, dy);
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Overlay {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let (key, key_state) = match event {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => (key, key_state),
            wl_keyboard::Event::Enter { surface, .. } => {
                state.typing = state.screen_of(&surface);
                // The window of another screen came later and took it, and sway holds the pointer no more
                if state.typing.is_some() && state.held.as_ref().is_some_and(|(id, _)| Some(*id) != state.typing) {
                    state.let_go();
                    state.hold(qh);
                }
                return;
            }
            wl_keyboard::Event::Leave { .. } => {
                state.typing = None;
                return;
            }
            _ => return,
        };
        let pressed = key_state == KeyState::Pressed;
        match key {
            KEY_ESC if pressed => state.outcome = Some(Outcome::Cancelled),
            KEY_SPACE => {
                state.moving = pressed;
                if let Some((_, drag)) = &mut state.drag {
                    drag.let_go();
                }
            }
            KEY_LEFTSHIFT | KEY_RIGHTSHIFT => {
                state.square = pressed;
                if let Some((_, drag)) = &mut state.drag {
                    drag.let_go();
                }
                state.mark_dirty();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Overlay {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, .. } if interface == WlOutput::interface().name => {
                let _: WlOutput = registry.bind(name, 2, qh, Watched);
            }
            // A removed output's memory is freed too. What else goes is rare
            wl_registry::Event::GlobalRemove { .. } => state.changed = Some(Instant::now()),
            _ => {}
        }
    }
}

delegate_noop!(Overlay: WlCompositor);
delegate_noop!(Overlay: WlSubcompositor);
delegate_noop!(Overlay: WlSubsurface);
delegate_noop!(Overlay: WlRegion);
delegate_noop!(Overlay: WlShmPool);
delegate_noop!(Overlay: ZwpPointerConstraintsV1);
delegate_noop!(Overlay: ZwpRelativePointerManagerV1);
delegate_noop!(Overlay: ignore ZwpConfinedPointerV1);
delegate_noop!(Overlay: WpViewporter);
delegate_noop!(Overlay: WpViewport);
delegate_noop!(Overlay: WpAlphaModifierV1);
delegate_noop!(Overlay: WpAlphaModifierSurfaceV1);
delegate_noop!(Overlay: WpSinglePixelBufferManagerV1);
delegate_noop!(Overlay: WpCursorShapeManagerV1);
delegate_noop!(Overlay: WpCursorShapeDeviceV1);
delegate_noop!(Overlay: ZwlrLayerShellV1);
delegate_noop!(Overlay: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(Overlay: ExtImageCaptureSourceV1);
delegate_noop!(Overlay: ExtImageCopyCaptureManagerV1);
delegate_noop!(Overlay: ignore ZwpLinuxDmabufV1);
delegate_noop!(Overlay: ignore WlShm);
delegate_noop!(Overlay: ignore WlBuffer);
delegate_noop!(Overlay: ignore WlSurface);
