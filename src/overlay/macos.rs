use anyhow::{Context, Result};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent,
    NSEventMask, NSPanel, NSScreen, NSStatusWindowLevel, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::CFData;
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CALayer, CATransaction};

use super::{Frame, Window};

/// Space between the window and the Dock or the screen's edge, in points.
const MARGIN: f64 = 8.0;

pub struct Surface {
    app: Retained<NSApplication>,
    panel: Retained<NSPanel>,
    layer: Retained<CALayer>,
    main: MainThreadMarker,
    visible: bool,
}

impl Surface {
    /// The screen with the pointer, which is where the user is working.
    fn screen(&self) -> Option<Retained<NSScreen>> {
        let mouse = NSEvent::mouseLocation();
        NSScreen::screens(self.main)
            .iter()
            .find(|s| {
                let f = s.frame();
                (f.origin.x..f.origin.x + f.size.width).contains(&mouse.x)
                    && (f.origin.y..=f.origin.y + f.size.height).contains(&mouse.y)
            })
            .or_else(|| NSScreen::mainScreen(self.main))
    }

    /// The screen the window is on, or the one it is about to appear on.
    fn target(&self) -> Option<Retained<NSScreen>> {
        self.visible
            .then(|| self.panel.screen())
            .flatten()
            .or_else(|| self.screen())
    }
}

fn image(frame: &Frame) -> Option<objc2_core_foundation::CFRetained<CGImage>> {
    let data = CFData::from_bytes(&frame.rgba);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: the provider holds exactly width * height RGBA pixels, and `decode` may be null.
    unsafe {
        CGImage::new(
            frame.width,
            frame.height,
            8,
            32,
            frame.width * 4,
            Some(&space),
            CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0),
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

impl Window for Surface {
    fn open() -> Result<Self> {
        let main = MainThreadMarker::new().context("windows need the main thread")?;
        autoreleasepool(|_| {
            let app = NSApplication::sharedApplication(main);
            // No Dock icon and no menu bar, also when started from a terminal.
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            app.finishLaunching();
            let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(main),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0)),
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: the panel is owned by `Retained`, so closing must not release it too.
            unsafe { panel.setReleasedWhenClosed(false) };
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setHasShadow(false);
            panel.setIgnoresMouseEvents(true);
            panel.setHidesOnDeactivate(false);
            panel.setLevel(NSStatusWindowLevel);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            let view = panel.contentView().context("the window has no content view")?;
            view.setWantsLayer(true);
            let layer = view.layer().context("the window has no layer")?;
            Ok(Self {
                app,
                panel,
                layer,
                main,
                visible: false,
            })
        })
    }

    fn scale(&self) -> f32 {
        autoreleasepool(|_| {
            self.target()
                .map_or(1.0, |s| s.backingScaleFactor() as f32)
        })
    }

    fn present(&mut self, frame: &Frame) -> Result<()> {
        autoreleasepool(|_| {
            let screen = self.target().context("there is no screen")?;
            let scale = screen.backingScaleFactor();
            let area = screen.visibleFrame();
            let size = NSSize::new(frame.width as f64 / scale, frame.height as f64 / scale);
            let origin = NSPoint::new(
                (area.origin.x + (area.size.width - size.width) / 2.0).round(),
                area.origin.y + MARGIN,
            );
            let image = image(frame).context("cannot make an image of the indicator")?;
            CATransaction::begin();
            // Without this every frame would cross-fade into the next.
            CATransaction::setDisableActions(true);
            let rect = NSRect::new(origin, size);
            if !self.visible || self.panel.frame() != rect {
                self.panel.setFrame_display(rect, false);
            }
            self.layer.setContentsScale(scale);
            // SAFETY: a CGImage is a valid layer content.
            unsafe { self.layer.setContents(Some((*image).as_ref())) };
            CATransaction::commit();
            if !self.visible {
                self.panel.orderFrontRegardless();
                self.visible = true;
            }
            // No AppKit run loop is running to flush for us.
            CATransaction::flush();
            Ok(())
        })
    }

    fn hide(&mut self) {
        autoreleasepool(|_| {
            self.panel.orderOut(None);
            CATransaction::flush();
        });
        self.visible = false;
    }

    fn pump(&mut self) {
        autoreleasepool(|_| {
            // SAFETY: reading a constant exported by Foundation.
            let mode = unsafe { NSDefaultRunLoopMode };
            while let Some(event) = self.app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&NSDate::distantPast()),
                mode,
                true,
            ) {
                self.app.sendEvent(&event);
            }
        });
    }
}
