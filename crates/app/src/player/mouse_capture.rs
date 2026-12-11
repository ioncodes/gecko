use iced::window::Window;

#[derive(Default)]
pub struct MouseCapture {
    active: bool,
    last: Option<(i32, i32)>,
    #[cfg(target_os = "linux")]
    wayland: Option<wayland::Capture>,
}

impl MouseCapture {
    pub const RECLIP_ON_MOVE: bool = cfg!(target_os = "windows");

    pub fn set(&mut self, window: &dyn Window, capture: bool) -> anyhow::Result<()> {
        if self.active == capture && !(capture && Self::RECLIP_ON_MOVE) {
            return Ok(());
        }

        self.confine(window, capture)?;
        if self.active != capture {
            self.last = None;
        }
        self.active = capture;

        Ok(())
    }

    pub fn poll(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(capture) = &mut self.wayland {
            capture.poll();
        }
    }

    pub fn take_motion(&mut self, window: &dyn Window) -> anyhow::Result<(i32, i32)> {
        if !self.active {
            return Ok((0, 0));
        }

        let (cursor, size) = self.cursor(window)?;
        let center = (size.0 / 2, size.1 / 2);
        let delta = self.last.map_or((0, 0), |last| (cursor.0 - last.0, cursor.1 - last.1));

        let strayed = (cursor.0 - center.0).abs() > size.0 / 4 || (cursor.1 - center.1).abs() > size.1 / 4;
        self.last = Some(if strayed {
            self.warp(window, center)?;
            center
        } else {
            cursor
        });

        Ok(delta)
    }
}

#[cfg(target_os = "linux")]
impl MouseCapture {
    fn confine(&mut self, window: &dyn Window, capture: bool) -> anyhow::Result<()> {
        use iced::window::raw_window_handle::RawWindowHandle;

        match window.window_handle()?.as_raw() {
            RawWindowHandle::Wayland(surface) => {
                if self.wayland.is_none() && capture {
                    self.wayland = Some(wayland::Capture::new(window, surface)?);
                }

                if let Some(wayland) = &mut self.wayland {
                    wayland.set(capture)?;
                }

                Ok(())
            }
            RawWindowHandle::Xlib(_) => self::confine_x11(window, capture),
            _ => anyhow::bail!("mouse confinement is unsupported on this window system"),
        }
    }

    fn cursor(&self, window: &dyn Window) -> anyhow::Result<((i32, i32), (i32, i32))> {
        let (xlib, display, target) = self::x11(window)?;

        unsafe {
            let mut attributes = std::mem::zeroed::<xlib::XWindowAttributes>();
            anyhow::ensure!(
                (xlib.XGetWindowAttributes)(display, target, &mut attributes) != 0,
                "XGetWindowAttributes failed"
            );

            let (mut root, mut child) = (0, 0);
            let (mut root_x, mut root_y, mut x, mut y, mut mask) = (0, 0, 0, 0, 0);
            anyhow::ensure!(
                (xlib.XQueryPointer)(
                    display,
                    target,
                    &mut root,
                    &mut child,
                    &mut root_x,
                    &mut root_y,
                    &mut x,
                    &mut y,
                    &mut mask,
                ) != 0,
                "XQueryPointer failed"
            );

            Ok(((x, y), (attributes.width, attributes.height)))
        }
    }

    fn warp(&self, window: &dyn Window, position: (i32, i32)) -> anyhow::Result<()> {
        let (xlib, display, target) = self::x11(window)?;

        unsafe {
            (xlib.XWarpPointer)(display, 0, target, 0, 0, 0, 0, position.0, position.1);
            (xlib.XFlush)(display);
        }

        Ok(())
    }
}

#[cfg(target_os = "linux")]
use x11_dl::xlib;

#[cfg(target_os = "linux")]
fn x11(window: &dyn Window) -> anyhow::Result<(&'static xlib::Xlib, *mut xlib::Display, u64)> {
    use iced::window::raw_window_handle::{RawDisplayHandle, RawWindowHandle};
    use std::sync::OnceLock;

    static XLIB: OnceLock<Result<xlib::Xlib, String>> = OnceLock::new();

    let RawWindowHandle::Xlib(handle) = window.window_handle()?.as_raw() else {
        anyhow::bail!("unsupported window system");
    };
    let RawDisplayHandle::Xlib(display) = window.display_handle()?.as_raw() else {
        anyhow::bail!("missing X11 display");
    };

    let display = display.display.ok_or_else(|| anyhow::anyhow!("missing X11 display"))?;
    let xlib = XLIB
        .get_or_init(|| xlib::Xlib::open().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))?;

    Ok((xlib, display.as_ptr().cast(), handle.window))
}

#[cfg(target_os = "linux")]
fn confine_x11(window: &dyn Window, capture: bool) -> anyhow::Result<()> {
    let (xlib, display, target) = self::x11(window)?;

    // SAFETY: iced lends live Xlib handles on the window's event thread.
    unsafe {
        (xlib.XUngrabPointer)(display, xlib::CurrentTime);

        if capture {
            let result = (xlib.XGrabPointer)(
                display,
                target,
                xlib::True,
                (xlib::ButtonPressMask
                    | xlib::ButtonReleaseMask
                    | xlib::PointerMotionMask
                    | xlib::EnterWindowMask
                    | xlib::LeaveWindowMask) as u32,
                xlib::GrabModeAsync,
                xlib::GrabModeAsync,
                target,
                0,
                xlib::CurrentTime,
            );
            anyhow::ensure!(result == xlib::GrabSuccess, "X11 mouse capture failed: {result}");
        }

        (xlib.XFlush)(display);
    }

    Ok(())
}

#[cfg(target_os = "windows")]
impl MouseCapture {
    fn confine(&mut self, window: &dyn Window, capture: bool) -> anyhow::Result<()> {
        use iced::window::raw_window_handle::RawWindowHandle;
        use windows_sys::Win32::Foundation::{POINT, RECT};
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        use windows_sys::Win32::UI::WindowsAndMessaging::{ClipCursor, GetClientRect};

        let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
            anyhow::bail!("mouse confinement is unsupported on this window system");
        };

        // SAFETY: iced lends a live HWND; all output pointers are valid stack storage.
        unsafe {
            let mut rect = RECT::default();

            if capture {
                let hwnd = handle.hwnd.get() as _;
                anyhow::ensure!(GetClientRect(hwnd, &mut rect) != 0, "GetClientRect failed");

                let mut origin = POINT::default();
                anyhow::ensure!(ClientToScreen(hwnd, &mut origin) != 0, "ClientToScreen failed");

                rect.left += origin.x;
                rect.right += origin.x;
                rect.top += origin.y;
                rect.bottom += origin.y;
            }

            anyhow::ensure!(
                ClipCursor(if capture { &rect } else { std::ptr::null() }) != 0,
                "ClipCursor failed"
            );
        }

        Ok(())
    }

    fn cursor(&self, window: &dyn Window) -> anyhow::Result<((i32, i32), (i32, i32))> {
        use iced::window::raw_window_handle::RawWindowHandle;
        use windows_sys::Win32::Foundation::{POINT, RECT};
        use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos};

        let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
            anyhow::bail!("unsupported window system");
        };

        unsafe {
            let hwnd = handle.hwnd.get() as _;

            let mut cursor = POINT::default();
            anyhow::ensure!(GetCursorPos(&mut cursor) != 0, "GetCursorPos failed");
            anyhow::ensure!(ScreenToClient(hwnd, &mut cursor) != 0, "ScreenToClient failed");

            let mut rect = RECT::default();
            anyhow::ensure!(GetClientRect(hwnd, &mut rect) != 0, "GetClientRect failed");

            Ok(((cursor.x, cursor.y), (rect.right, rect.bottom)))
        }
    }

    fn warp(&self, window: &dyn Window, position: (i32, i32)) -> anyhow::Result<()> {
        use iced::window::raw_window_handle::RawWindowHandle;
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;

        let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
            anyhow::bail!("unsupported window system");
        };

        unsafe {
            let mut origin = POINT::default();
            anyhow::ensure!(
                ClientToScreen(handle.hwnd.get() as _, &mut origin) != 0,
                "ClientToScreen failed"
            );
            anyhow::ensure!(
                SetCursorPos(origin.x + position.0, origin.y + position.1) != 0,
                "SetCursorPos failed"
            );
        }

        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl MouseCapture {
    fn confine(&mut self, _window: &dyn Window, _capture: bool) -> anyhow::Result<()> {
        anyhow::bail!("mouse confinement is unsupported on this window system")
    }

    fn cursor(&self, _window: &dyn Window) -> anyhow::Result<((i32, i32), (i32, i32))> {
        anyhow::bail!("unsupported window system")
    }

    fn warp(&self, _window: &dyn Window, _position: (i32, i32)) -> anyhow::Result<()> {
        anyhow::bail!("unsupported window system")
    }
}

#[cfg(target_os = "windows")]
impl Drop for MouseCapture {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: a null rectangle releases this process's cursor clip on window close.
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::ClipCursor(std::ptr::null());
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod wayland {
    use iced::window::Window;
    use iced::window::raw_window_handle::{RawDisplayHandle, WaylandWindowHandle};
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_pointer, wl_registry, wl_seat, wl_surface};
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_confined_pointer_v1::ZwpConfinedPointerV1;
    use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::{
        Lifetime, ZwpPointerConstraintsV1,
    };

    pub struct Capture {
        connection: Connection,
        queue: EventQueue<State>,
        constraints: ZwpPointerConstraintsV1,
        seat: wl_seat::WlSeat,
        surface: wl_surface::WlSurface,
        confined: Option<(ZwpConfinedPointerV1, wl_pointer::WlPointer)>,
    }

    impl Capture {
        pub fn new(window: &dyn Window, surface: WaylandWindowHandle) -> anyhow::Result<Self> {
            let RawDisplayHandle::Wayland(display) = window.display_handle()?.as_raw() else {
                anyhow::bail!("missing Wayland display");
            };

            // SAFETY: the handles belong to iced's live window/display. This backend borrows
            // the display, and never destroys the foreign surface.
            let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
            let connection = Connection::from_backend(backend);

            let surface_id =
                unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface.surface.as_ptr().cast())? };
            let surface = wl_surface::WlSurface::from_id(&connection, surface_id)?;

            let (globals, queue) = registry_queue_init::<State>(&connection)?;
            let qh = queue.handle();

            let constraints = globals
                .bind(&qh, 1..=1, ())
                .map_err(|_| anyhow::anyhow!("compositor does not support pointer confinement"))?;

            let seat = globals
                .bind(&qh, 5..=5, ())
                .map_err(|_| anyhow::anyhow!("missing Wayland seat"))?;

            Ok(Self {
                connection,
                queue,
                constraints,
                seat,
                surface,
                confined: None,
            })
        }

        pub fn set(&mut self, capture: bool) -> anyhow::Result<()> {
            if !capture {
                self::release(&mut self.confined);
            } else if self.confined.is_none() {
                let qh = self.queue.handle();
                let pointer = self.seat.get_pointer(&qh, ());
                let confined =
                    self.constraints
                        .confine_pointer(&self.surface, &pointer, None, Lifetime::Persistent, &qh, ());

                self.confined = Some((confined, pointer));
            }

            self.connection.flush()?;

            Ok(())
        }

        pub fn poll(&mut self) {
            let _ = self.queue.dispatch_pending(&mut State);
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            self::release(&mut self.confined);

            self.constraints.destroy();
            self.seat.release();

            let _ = self.connection.flush();
        }
    }

    fn release(confined: &mut Option<(ZwpConfinedPointerV1, wl_pointer::WlPointer)>) {
        if let Some((confined, pointer)) = confined.take() {
            confined.destroy();
            pointer.release();
        }
    }

    struct State;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(State: ignore wl_seat::WlSeat);
    delegate_noop!(State: ignore wl_pointer::WlPointer);
    delegate_noop!(State: ignore ZwpPointerConstraintsV1);
    delegate_noop!(State: ignore ZwpConfinedPointerV1);
}
