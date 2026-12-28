use anyhow::{Context, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::{Frame, Window};

/// A layered window that draws with per-pixel transparency and never takes focus or clicks.
pub struct Surface {
    window: HWND,
    memory: HDC,
    bitmap: Option<Bitmap>,
    visible: bool,
}

struct Bitmap {
    handle: HBITMAP,
    pixels: *mut u8,
    width: usize,
    height: usize,
}

/// The screen with the focused window.
fn monitor() -> HMONITOR {
    // SAFETY: both calls accept any window handle, also none.
    unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY) }
}

impl Surface {
    fn bitmap(&mut self, width: usize, height: usize) -> Result<*mut u8> {
        if let Some(b) = &self.bitmap
            && (b.width, b.height) == (width, height)
        {
            return Ok(b.pixels);
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Negative: the first row is the top one.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        // SAFETY: the header describes a 32-bit bitmap; the old one is deleted after it has
        // been replaced in the device context.
        let handle = unsafe {
            let handle = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)?;
            SelectObject(self.memory, handle.into());
            if let Some(old) = self.bitmap.take() {
                let _ = DeleteObject(old.handle.into());
            }
            handle
        };
        let pixels = pixels.cast::<u8>();
        self.bitmap = Some(Bitmap {
            handle,
            pixels,
            width,
            height,
        });
        Ok(pixels)
    }
}

impl Window for Surface {
    fn open() -> Result<Self> {
        // SAFETY: creates a window of a system class and a memory device context.
        unsafe {
            // Fails harmlessly if the process already chose.
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let window = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .context("cannot create the indicator window")?;
            Ok(Self {
                window,
                memory: CreateCompatibleDC(None),
                bitmap: None,
                visible: false,
            })
        }
    }

    fn scale(&self) -> f32 {
        let (mut x, mut y) = (96, 96);
        // SAFETY: writes two numbers; they keep their defaults if it fails.
        let _ = unsafe { GetDpiForMonitor(monitor(), MDT_EFFECTIVE_DPI, &mut x, &mut y) };
        x as f32 / 96.0
    }

    fn present(&mut self, frame: &Frame) -> Result<()> {
        let pixels = self.bitmap(frame.width, frame.height)?;
        // SAFETY: the bitmap holds exactly width * height pixels of four bytes.
        let target =
            unsafe { std::slice::from_raw_parts_mut(pixels, frame.width * frame.height * 4) };
        for (bgra, rgba) in target
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(frame.rgba.as_chunks::<4>().0)
        {
            bgra.copy_from_slice(&[rgba[2], rgba[1], rgba[0], rgba[3]]);
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` has its size set.
        unsafe { GetMonitorInfoW(monitor(), &mut info) }
            .ok()
            .context("cannot find the screen")?;
        let work = info.rcWork;
        let size = SIZE {
            cx: frame.width as i32,
            cy: frame.height as i32,
        };
        let position = POINT {
            x: work.left + (work.right - work.left - size.cx) / 2,
            y: work.bottom - size.cy,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: the window and the device context are ours and the bitmap has this size.
        unsafe {
            UpdateLayeredWindow(
                self.window,
                None,
                Some(&position),
                Some(&size),
                Some(self.memory),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .context("cannot draw the indicator")?;
            if !self.visible {
                // Above other topmost windows, without activating.
                SetWindowPos(
                    self.window,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )?;
                self.visible = true;
            }
        }
        Ok(())
    }

    fn hide(&mut self) {
        // SAFETY: our own window.
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        self.visible = false;
    }

    fn pump(&mut self) {
        let mut message = MSG::default();
        // SAFETY: a plain message loop.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: created by this value and not used afterwards.
        unsafe {
            let _ = DestroyWindow(self.window);
            let _ = DeleteDC(self.memory);
            if let Some(b) = self.bitmap.take() {
                let _ = DeleteObject(b.handle.into());
            }
        }
    }
}
