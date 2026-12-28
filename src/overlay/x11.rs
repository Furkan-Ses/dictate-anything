//! An override-redirect ARGB window: above everything, never focused, the pointer passes through.
//! On Wayland it lives in XWayland.

use anyhow::{Context, Result};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ClipOrdering, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, ImageFormat, PropMode, StackMode, VisualClass, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{Frame, Window};

/// Distance from the bottom of the screen in logical pixels, clear of most panels.
const MARGIN: f32 = 40.0;

pub struct Surface {
    conn: RustConnection,
    root: u32,
    screen_size: (u16, u16),
    window: u32,
    gc: u32,
    scale: f32,
    visible: bool,
}

/// The desktop's text scaling, which follows the screen's scale factor.
fn read_scale(conn: &RustConnection) -> f32 {
    x11rb::resource_manager::new_from_default(conn)
        .ok()
        .and_then(|db| db.get_value::<f32>("Xft.dpi", "Xft.Dpi").ok().flatten())
        .filter(|dpi| dpi.is_finite())
        .map_or(1.0, |dpi| (dpi / 96.0).clamp(0.5, 4.0))
}

impl Surface {
    /// The primary monitor, else the first one, else the whole screen.
    fn monitor(&self) -> (i32, i32, i32, i32) {
        let monitors = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.monitors)
            .unwrap_or_default();
        monitors
            .iter()
            .find(|m| m.primary)
            .or(monitors.first())
            .map_or(
                (0, 0, self.screen_size.0.into(), self.screen_size.1.into()),
                |m| (m.x.into(), m.y.into(), m.width.into(), m.height.into()),
            )
    }
}

impl Window for Surface {
    fn open() -> Result<Self> {
        let (conn, number) = x11rb::connect(None).context("no X display")?;
        let screen = &conn.setup().roots[number];
        let root = screen.root;
        let screen_size = (screen.width_in_pixels, screen.height_in_pixels);
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| &d.visuals)
            .find(|v| v.class == VisualClass::TRUE_COLOR)
            .context("the display has no transparent (32-bit) visual")?
            .visual_id;
        let colormap = conn.generate_id()?;
        conn.create_colormap(ColormapAlloc::NONE, colormap, root, visual)?;
        let window = conn.generate_id()?;
        let attributes = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .override_redirect(1)
            .colormap(colormap);
        conn.create_window(
            32,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &attributes,
        )?
        .check()?;
        // An empty input region lets every click through.
        conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        )?
        .check()
        .context("the display cannot make a click-through window")?;
        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"dictate-anything\0dictate-anything\0",
        )?;
        let kind = conn.intern_atom(false, b"_NET_WM_WINDOW_TYPE")?.reply()?;
        let notification = conn
            .intern_atom(false, b"_NET_WM_WINDOW_TYPE_NOTIFICATION")?
            .reply()?;
        conn.change_property32(
            PropMode::REPLACE,
            window,
            kind.atom,
            AtomEnum::ATOM,
            &[notification.atom],
        )?;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, window, &CreateGCAux::new())?;
        conn.flush()?;
        let scale = read_scale(&conn);
        Ok(Self {
            conn,
            root,
            screen_size,
            window,
            gc,
            scale,
            visible: false,
        })
    }

    fn scale(&self) -> f32 {
        self.scale
    }

    fn present(&mut self, frame: &Frame) -> Result<()> {
        let (width, height) = (u16::try_from(frame.width)?, u16::try_from(frame.height)?);
        if !self.visible {
            // Monitors and scaling may have changed since the last time.
            self.scale = read_scale(&self.conn);
            let (x, y, w, h) = self.monitor();
            let margin = (MARGIN * self.scale) as i32;
            let place = ConfigureWindowAux::new()
                .x(x + (w - i32::from(width)) / 2)
                .y(y + h - i32::from(height) - margin)
                .width(u32::from(width))
                .height(u32::from(height))
                .stack_mode(StackMode::ABOVE);
            self.conn.configure_window(self.window, &place)?;
            self.conn.map_window(self.window)?;
            self.visible = true;
        }
        let bgra: Vec<u8> = frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect();
        self.conn.put_image(
            ImageFormat::Z_PIXMAP,
            self.window,
            self.gc,
            width,
            height,
            0,
            0,
            0,
            32,
            &bgra,
        )?;
        self.conn.flush()?;
        Ok(())
    }

    fn hide(&mut self) {
        if self.visible {
            let _ = self.conn.unmap_window(self.window);
            let _ = self.conn.flush();
            self.visible = false;
        }
    }

    fn pump(&mut self) {
        while let Ok(Some(_)) = self.conn.poll_for_event() {}
    }
}
