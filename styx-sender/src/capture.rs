// Portions of this file (the wlr-layer-shell input-capture logic, Wayland
// Dispatch handlers, and the pointer grab/ungrab and event-queue plumbing)
// are derived from lan-mouse (input-capture/src/layer_shell.rs) by
// Ferdinand Schober, licensed under GPL-3.0-or-later.
// Upstream: https://github.com/feschber/lan-mouse
//
// This file, and styx as a whole, is distributed under GPL-3.0-or-later.
// See the LICENSE file at the repository root.

use std::{
    collections::VecDeque,
    env,
    fs::File,
    io::{self, BufWriter, ErrorKind, Write},
    os::fd::{AsFd, AsRawFd, RawFd},
    sync::Arc,
    task::{Context, Poll, ready},
    time::Instant,
};

use tokio::io::unix::AsyncFd;

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum,
    backend::{ReadEventsGuard, WaylandError},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer, wl_compositor,
        wl_keyboard::{self, WlKeyboard},
        wl_output::{self, WlOutput},
        wl_pointer::{self, WlPointer},
        wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool,
        wl_surface::WlSurface,
    },
};

use wayland_protocols::wp::{
    pointer_constraints::zv1::client::{
        zwp_locked_pointer_v1::ZwpLockedPointerV1,
        zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
    },
    relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
    },
    keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
        zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
    },
};

use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

use styx_proto::Event;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    fn anchor(&self) -> Anchor {
        match self {
            Edge::Left => Anchor::Left | Anchor::Top | Anchor::Bottom,
            Edge::Right => Anchor::Right | Anchor::Top | Anchor::Bottom,
            Edge::Top => Anchor::Top | Anchor::Left | Anchor::Right,
            Edge::Bottom => Anchor::Bottom | Anchor::Left | Anchor::Right,
        }
    }
}

#[derive(Debug)]
pub enum CaptureEvent {
    Begin { from_bottom: f64, source_height: f64 },
    Input(Event),
    Released,
}

struct Globals {
    compositor: wl_compositor::WlCompositor,
    pointer_constraints: ZwpPointerConstraintsV1,
    relative_pointer_manager: ZwpRelativePointerManagerV1,
    shortcut_inhibit_manager: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    seat: wl_seat::WlSeat,
    shm: wl_shm::WlShm,
    layer_shell: ZwlrLayerShellV1,
    xdg_output_manager: ZxdgOutputManagerV1,
}

#[derive(Debug, Clone)]
struct OutputInfo {
    // wl_registry global name, used to match GlobalRemove on hotplug.
    global: u32,
    xdg_output: Option<ZxdgOutputV1>,
    // Set when the compositor closed our surface on this output; cleared
    // on the output's next done event. Keeps us from recreating a surface
    // on an output that is about to be removed.
    closed: bool,
    name: String,
    description: String,
    position: (i32, i32),
    size: (i32, i32),
}

struct Window {
    buffer: wl_buffer::WlBuffer,
    surface: WlSurface,
    layer_surface: ZwlrLayerSurfaceV1,
    // Configured monitor name this window was created for.
    monitor: String,
    output: WlOutput,
    name: String,
    position: (i32, i32),
    size: (i32, i32),
}

impl Drop for Window {
    fn drop(&mut self) {
        self.layer_surface.destroy();
        self.surface.destroy();
        self.buffer.destroy();
    }
}

struct State {
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    pointer_lock: Option<ZwpLockedPointerV1>,
    rel_pointer: Option<ZwpRelativePointerV1>,
    shortcut_inhibitor: Option<ZwpKeyboardShortcutsInhibitorV1>,
    windows: Vec<Arc<Window>>,
    active_window: Option<Arc<Window>>,
    focused: bool,
    g: Globals,
    wayland_fd: RawFd,
    read_guard: Option<ReadEventsGuard>,
    qh: QueueHandle<Self>,
    pending_events: VecDeque<CaptureEvent>,
    output_info: Vec<(WlOutput, OutputInfo)>,
    monitors: Vec<String>,
    scroll: ScrollAccum,
    edge: Edge,
    max_from_bottom: Option<f64>,
    // When Some(deadline) and now < deadline, the Enter handler refuses
    // to lock the pointer. Main arms this during force-release cooldown
    // so the compositor can't drag us back into a Lock/Unlock loop while
    // we are meant to be idle. Cleared lazily on the next Enter past the
    // deadline. See `Capture::suppress_grab_until`.
    grab_suppressed_until: Option<Instant>,
}

struct Inner {
    state: State,
    queue: EventQueue<State>,
}

impl AsRawFd for Inner {
    fn as_raw_fd(&self) -> RawFd {
        self.state.wayland_fd
    }
}

pub struct Capture {
    inner: AsyncFd<Inner>,
}

impl Capture {
    pub fn new(monitors: &[String], edge: Edge) -> Result<Self, Box<dyn std::error::Error>> {
        if monitors.is_empty() {
            return Err("no monitors configured for capture".into());
        }

        let conn = Connection::connect_to_env()?;
        let (g, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();

        let compositor: wl_compositor::WlCompositor = g.bind(&qh, 4..=6, ())?;
        let xdg_output_manager: ZxdgOutputManagerV1 = g.bind(&qh, 1..=3, ())?;
        let shm: wl_shm::WlShm = g.bind(&qh, 1..=1, ())?;
        let layer_shell: ZwlrLayerShellV1 = g.bind(&qh, 3..=4, ())?;
        let seat: wl_seat::WlSeat = g.bind(&qh, 7..=9, ())?;
        let pointer_constraints: ZwpPointerConstraintsV1 = g.bind(&qh, 1..=1, ())?;
        let relative_pointer_manager: ZwpRelativePointerManagerV1 = g.bind(&qh, 1..=1, ())?;

        let shortcut_inhibit_manager: Option<ZwpKeyboardShortcutsInhibitManagerV1> =
            g.bind(&qh, 1..=1, ()).ok();
        if shortcut_inhibit_manager.is_none() {
            log::warn!("shortcut_inhibit_manager not available; compositor keybinds will not be captured");
        }

        let globals = Globals {
            compositor,
            shm,
            layer_shell,
            seat,
            pointer_constraints,
            relative_pointer_manager,
            shortcut_inhibit_manager,
            xdg_output_manager,
        };

        queue.flush()?;
        let wayland_fd = queue.as_fd().as_raw_fd();

        let mut state = State {
            pointer: None,
            keyboard: None,
            g: globals,
            pointer_lock: None,
            rel_pointer: None,
            shortcut_inhibitor: None,
            windows: Vec::new(),
            active_window: None,
            focused: false,
            qh,
            wayland_fd,
            read_guard: None,
            pending_events: VecDeque::new(),
            output_info: vec![],
            monitors: monitors.to_vec(),
            scroll: ScrollAccum::default(),
            edge,
            max_from_bottom: None,
            grab_suppressed_until: None,
        };

        // Read wl_output globals. The registry handler also requests
        // xdg_output info for each output as it is announced.
        conn.display().get_registry(&state.qh, ());
        queue.roundtrip(&mut state)?;
        queue.roundtrip(&mut state)?;

        // Create an edge layer surface on each configured monitor.
        // Surfaces are recreated from the output handlers whenever a
        // monitor is hotplugged (e.g. powered off by DPMS and back on).
        state.sync_windows();
        if let Some(missing) = monitors
            .iter()
            .find(|m| !state.windows.iter().any(|w| &w.monitor == *m))
        {
            return Err(format!("monitor '{}' not found", missing).into());
        }

        queue.flush()?;

        let read_guard = loop {
            match queue.prepare_read() {
                Some(r) => break r,
                None => {
                    queue.dispatch_pending(&mut state)?;
                }
            }
        };
        state.read_guard = Some(read_guard);

        let inner = AsyncFd::new(Inner { queue, state })?;
        Ok(Capture { inner })
    }

    /// Set the maximum from_bottom that should trigger capture.
    /// Crossover above this height (from the bottom) is blocked.
    pub fn set_max_from_bottom(&mut self, max: f64) {
        self.inner.get_mut().state.max_from_bottom = Some(max);
    }

    pub fn release(&mut self) {
        let inner = self.inner.get_mut();
        inner.state.ungrab();
        let _ = inner.flush_events();
    }

    /// Arm grab suppression until `deadline`. Until then, any pointer
    /// Enter into an edge surface is ignored (no pointer lock taken, no
    /// `Begin` event emitted). Used to damp the compositor force-release
    /// loop: without this, each Enter/Leave cycle would re-lock the
    /// pointer and re-emit Released events faster than the main loop
    /// could drain them. Cleared lazily on the next Enter past the
    /// deadline, so no timer is needed.
    pub fn suppress_grab_until(&mut self, deadline: Instant) {
        let state = &mut self.inner.get_mut().state;
        // Drop any current grab so the compositor sees an immediately
        // unlocked pointer; otherwise a pending Leave could still fire
        // the "released pointer unexpectedly" warning once.
        state.ungrab();
        state.grab_suppressed_until = Some(deadline);
    }

    pub fn poll_event(&mut self, cx: &mut Context<'_>) -> Poll<Option<CaptureEvent>> {
        if let Some(event) = self.inner.get_mut().state.pending_events.pop_front() {
            return Poll::Ready(Some(event));
        }

        loop {
            let mut guard = match ready!(self.inner.poll_read_ready_mut(cx)) {
                Ok(guard) => guard,
                Err(e) => {
                    log::error!("wayland fd error: {e}");
                    return Poll::Ready(None);
                }
            };

            {
                let inner = guard.get_inner_mut();
                while inner.read() {
                    if let Err(e) = inner.prepare_read() {
                        log::error!("wayland prepare_read error: {e}");
                        return Poll::Ready(None);
                    }
                }
                inner.dispatch_events();
                if let Err(e) = inner.flush_events() {
                    if e.kind() != ErrorKind::WouldBlock {
                        log::error!("wayland flush error: {e}");
                        return Poll::Ready(None);
                    }
                }
                if let Err(e) = inner.prepare_read() {
                    log::error!("wayland prepare_read error: {e}");
                    return Poll::Ready(None);
                }
            }

            guard.clear_ready();

            if let Some(event) = guard.get_inner_mut().state.pending_events.pop_front() {
                return Poll::Ready(Some(event));
            }
        }
    }
}

fn draw_surface(f: &mut File, width: u32, height: u32) {
    let mut buf = BufWriter::new(f);
    let debug = env::var("STYX_DEBUG_SURFACE").is_ok();
    let pixel = if debug { 0xff11d116u32 } else { 0x00000000u32 };
    for _ in 0..(width * height) {
        buf.write_all(&pixel.to_ne_bytes()).unwrap();
    }
}

// -- State methods --

impl State {
    fn find_window(&self, surface: &WlSurface) -> Option<Arc<Window>> {
        self.windows.iter().find(|w| &w.surface == surface).cloned()
    }

    fn grab(&mut self, window: Arc<Window>, pointer: &WlPointer, serial: u32) {
        pointer.set_cursor(serial, None, 0, 0);

        window.layer_surface.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        window.surface.commit();

        if self.pointer_lock.is_none() {
            self.pointer_lock = Some(self.g.pointer_constraints.lock_pointer(
                &window.surface,
                pointer,
                None,
                Lifetime::Persistent,
                &self.qh,
                (),
            ));
        }

        if self.rel_pointer.is_none() {
            self.rel_pointer = Some(
                self.g.relative_pointer_manager.get_relative_pointer(pointer, &self.qh, ()),
            );
        }

        if let Some(manager) = &self.g.shortcut_inhibit_manager {
            if self.shortcut_inhibitor.is_none() {
                self.shortcut_inhibitor =
                    Some(manager.inhibit_shortcuts(&window.surface, &self.g.seat, &self.qh, ()));
            }
        }

        self.active_window = Some(window);
        self.focused = true;
    }

    fn ungrab(&mut self) {
        if let Some(window) = self.active_window.take() {
            window.layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
            window.surface.commit();
        }

        if let Some(lock) = self.pointer_lock.take() {
            lock.destroy();
        }
        if let Some(rel) = self.rel_pointer.take() {
            rel.destroy();
        }
        if let Some(inhibitor) = self.shortcut_inhibitor.take() {
            inhibitor.destroy();
        }

        self.scroll.clear();
        self.focused = false;
    }

    fn output_done(&mut self, output: &WlOutput) {
        if let Some((_, info)) = self.output_info.iter_mut().find(|(o, _)| o == output) {
            info.closed = false;
        }
        self.sync_windows();
    }

    /// Create edge surfaces for any configured monitor that does not have
    /// one yet and whose output is present with complete xdg_output info.
    fn sync_windows(&mut self) {
        let mut changed = false;
        for monitor in self.monitors.clone() {
            if self.windows.iter().any(|w| w.monitor == monitor) {
                continue;
            }
            let Some((output, info)) = self
                .output_info
                .iter()
                .find(|(_, info)| {
                    !info.closed
                        && info.size != (0, 0)
                        && (info.name == monitor || info.description.contains(&monitor))
                })
                .cloned()
            else {
                continue;
            };
            match self.create_window(&monitor, &output, &info) {
                Ok(()) => changed = true,
                Err(e) => log::error!("failed to create edge surface on {}: {e}", info.name),
            }
        }
        if changed {
            let (span_min, span_max) = combined_span(&self.windows, self.edge);
            log::info!(
                "combined edge span: [{}, {}] (height {})",
                span_min,
                span_max,
                span_max - span_min,
            );
        }
    }

    fn create_window(&mut self, monitor: &str, output: &WlOutput, info: &OutputInfo) -> io::Result<()> {
        log::info!(
            "target monitor: {} ({}x{}) at ({},{})",
            info.name,
            info.size.0,
            info.size.1,
            info.position.0,
            info.position.1,
        );

        let (width, height) = match self.edge {
            Edge::Left | Edge::Right => (1u32, info.size.1 as u32),
            Edge::Top | Edge::Bottom => (info.size.0 as u32, 1u32),
        };

        let mut file = tempfile::tempfile()?;
        draw_surface(&mut file, width, height);

        let pool = self.g.shm.create_pool(file.as_fd(), (width * height * 4) as i32, &self.qh, ());
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            (width * 4) as i32,
            wl_shm::Format::Argb8888,
            &self.qh,
            (),
        );
        pool.destroy();
        let surface = self.g.compositor.create_surface(&self.qh, ());
        let layer_surface = self.g.layer_shell.get_layer_surface(
            &surface,
            Some(output),
            Layer::Overlay,
            "styx".into(),
            &self.qh,
            (),
        );

        layer_surface.set_anchor(self.edge.anchor());
        layer_surface.set_size(width, height);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_margin(0, 0, 0, 0);
        surface.set_input_region(None);
        surface.commit();

        self.windows.push(Arc::new(Window {
            buffer,
            surface,
            layer_surface,
            monitor: monitor.to_string(),
            output: output.clone(),
            name: info.name.clone(),
            position: info.position,
            size: info.size,
        }));
        Ok(())
    }

    /// Drop edge surfaces matching `pred`. If one of them holds the
    /// current grab, release it and tell main the capture ended.
    fn remove_windows(&mut self, pred: impl Fn(&Window) -> bool) {
        let active_removed = self.active_window.as_ref().is_some_and(|w| pred(w));
        if active_removed {
            let was_locked = self.pointer_lock.is_some();
            self.ungrab();
            if was_locked {
                self.pending_events.push_back(CaptureEvent::Released);
            }
        }
        self.windows.retain(|w| {
            if pred(w) {
                log::info!("edge surface on {} removed", w.name);
                false
            } else {
                true
            }
        });
    }
}

/// Compute the union span (min, max) along the axis perpendicular to the edge
/// across all configured windows. For left/right edges this is the Y span;
/// for top/bottom it is the X span. All values are in logical coordinates.
fn combined_span(windows: &[Arc<Window>], edge: Edge) -> (f64, f64) {
    let mut min = f64::MAX;
    let mut max = f64::MIN;
    for w in windows {
        let (a, b) = match edge {
            Edge::Left | Edge::Right => (
                w.position.1 as f64,
                (w.position.1 + w.size.1) as f64,
            ),
            Edge::Top | Edge::Bottom => (
                w.position.0 as f64,
                (w.position.0 + w.size.0) as f64,
            ),
        };
        if a < min { min = a; }
        if b > max { max = b; }
    }
    (min, max)
}

impl Inner {
    fn read(&mut self) -> bool {
        match self.state.read_guard.take().unwrap().read() {
            Ok(_) => true,
            Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => false,
            Err(WaylandError::Io(e)) => {
                log::error!("wayland socket read error: {e}");
                false
            }
            Err(WaylandError::Protocol(e)) => {
                panic!("wayland protocol violation: {e}");
            }
        }
    }

    fn prepare_read(&mut self) -> io::Result<()> {
        loop {
            match self.queue.prepare_read() {
                None => match self.queue.dispatch_pending(&mut self.state) {
                    Ok(_) => continue,
                    Err(DispatchError::Backend(WaylandError::Io(e))) => return Err(e),
                    Err(e) => panic!("wayland dispatch error: {e}"),
                },
                Some(r) => {
                    self.state.read_guard = Some(r);
                    return Ok(());
                }
            }
        }
    }

    fn dispatch_events(&mut self) {
        match self.queue.dispatch_pending(&mut self.state) {
            Ok(_) => {}
            Err(DispatchError::Backend(WaylandError::Io(e))) => {
                log::error!("wayland dispatch error: {e}");
            }
            Err(e) => panic!("wayland dispatch error: {e}"),
        }
    }

    fn flush_events(&mut self) -> io::Result<()> {
        match self.queue.flush() {
            Ok(_) => Ok(()),
            Err(WaylandError::Io(e)) => Err(e),
            Err(WaylandError::Protocol(e)) => panic!("wayland protocol violation: {e}"),
        }
    }
}

// -- Wayland dispatch implementations --

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) {
                if let Some(p) = state.pointer.take() {
                    p.release();
                }
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) {
                if let Some(k) = state.keyboard.take() {
                    k.release();
                }
                seat.get_keyboard(qh, ());
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y, .. } => {
                if let Some(window) = state.find_window(&surface) {
                    if let Some(deadline) = state.grab_suppressed_until {
                        if Instant::now() < deadline {
                            // Cooldown still active; refuse to lock.
                            // Silently absorb the Enter so the
                            // compositor-driven Enter/Leave thrash does
                            // not spam warnings or enqueue events.
                            return;
                        }
                        state.grab_suppressed_until = None;
                    }
                    let (span_min, span_max) = combined_span(&state.windows, state.edge);
                    let source_height = span_max - span_min;
                    let from_bottom = match state.edge {
                        Edge::Left | Edge::Right => {
                            let global_y = window.position.1 as f64 + surface_y;
                            span_max - global_y
                        }
                        Edge::Top | Edge::Bottom => {
                            let global_x = window.position.0 as f64 + surface_x;
                            span_max - global_x
                        }
                    };
                    // Block crossover above the receiver's screen height.
                    if let Some(max) = state.max_from_bottom {
                        if from_bottom > max {
                            return;
                        }
                    }
                    state.grab(window, pointer, serial);
                    state.pending_events.push_back(CaptureEvent::Begin { from_bottom, source_height });
                }
            }
            wl_pointer::Event::Leave { .. } => {
                let was_locked = state.pointer_lock.is_some();
                state.ungrab();
                if was_locked {
                    log::warn!("compositor released pointer unexpectedly");
                    state.pending_events.push_back(CaptureEvent::Released);
                }
            }
            wl_pointer::Event::Button { time: _, button, state: btn_state, .. } => {
                if state.focused {
                    state.pending_events.push_back(CaptureEvent::Input(
                        Event::MouseButton {
                            button,
                            state: u32::from(btn_state) as u8,
                        },
                    ));
                }
            }
            wl_pointer::Event::Axis { time: _, axis, value } => {
                if state.focused {
                    state.scroll.axis(u32::from(axis), value);
                }
            }
            wl_pointer::Event::AxisValue120 { axis, value120 } => {
                if state.focused {
                    state.scroll.value120(u32::from(axis), value120);
                }
            }
            // Scroll events are emitted from `frame` once all events for
            // one pointer frame are known. The protocol does not guarantee
            // whether `axis` or `axis_value120` arrives first (Hyprland
            // sends `axis` first), so deciding inside either handler either
            // duplicates or drops a scroll. Prefer axis_value120 when a
            // frame has both, and fall back to the continuous `axis` value
            // for touchpads/older compositors.
            wl_pointer::Event::Frame => {
                if state.focused {
                    for (axis, value) in state.scroll.finish() {
                        state.pending_events.push_back(CaptureEvent::Input(
                            Event::MouseScroll { axis: axis as u8, value },
                        ));
                    }
                } else {
                    state.scroll.clear();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        _state: &mut Self,
        _: &WlKeyboard,
        _event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Keyboard events from layer-shell are intentionally ignored.
        // Styx uses evdev for keyboard capture to avoid the stuck-key
        // issues that plague layer-shell keyboard forwarding.
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion {
            dx_unaccel: dx,
            dy_unaccel: dy,
            ..
        } = event
        {
            if state.focused {
                state.pending_events.push_back(CaptureEvent::Input(
                    Event::MouseMotion { dx, dy },
                ));
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, .. } => {
                if let Some(window) = state.windows.iter().find(|w| &w.layer_surface == layer_surface) {
                    window.surface.attach(Some(&window.buffer), 0, 0);
                    layer_surface.ack_configure(serial);
                    window.surface.commit();
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                // The compositor closes layer surfaces when their output
                // goes away. Drop ours; sync_windows recreates it once the
                // monitor comes back.
                let Some(window) = state.windows.iter().find(|w| &w.layer_surface == layer_surface) else {
                    return;
                };
                let output = window.output.clone();
                if let Some((_, info)) = state.output_info.iter_mut().find(|(o, _)| *o == output) {
                    info.closed = true;
                }
                state.remove_windows(|w| &w.layer_surface == layer_surface);
            }
            _ => {}
        }
    }
}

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

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        _registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == "wl_output" => {
                let output: WlOutput = _registry.bind(name, version.min(4), qh, ());
                let xdg_output = state.g.xdg_output_manager.get_xdg_output(&output, qh, output.clone());
                state.output_info.push((
                    output,
                    OutputInfo {
                        global: name,
                        xdg_output: Some(xdg_output),
                        closed: false,
                        name: String::new(),
                        description: String::new(),
                        position: (0, 0),
                        size: (0, 0),
                    },
                ));
            }
            wl_registry::Event::GlobalRemove { name } => {
                let Some(idx) = state.output_info.iter().position(|(_, info)| info.global == name) else {
                    return;
                };
                let (output, info) = state.output_info.remove(idx);
                if !info.name.is_empty() {
                    log::info!("monitor removed: {}", info.name);
                }
                state.remove_windows(|w| w.output == output);
                if let Some(xdg_output) = info.xdg_output {
                    xdg_output.destroy();
                }
                if output.version() >= 3 {
                    output.release();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // With xdg_output v3, wl_output.done marks the end of an update
        // to the xdg_output properties too.
        if let wl_output::Event::Done = event {
            state.output_done(output);
        }
    }
}

impl Dispatch<ZxdgOutputV1, WlOutput> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        output: &WlOutput,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let entry = state.output_info.iter_mut().find(|(o, _)| o == output);
        let Some((_, info)) = entry else { return };

        match event {
            zxdg_output_v1::Event::Name { name } => {
                info.name = name;
            }
            zxdg_output_v1::Event::Description { description } => {
                info.description = description;
            }
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                info.position = (x, y);
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                info.size = (width, height);
            }
            zxdg_output_v1::Event::Done => {
                state.output_done(output);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZxdgOutputManagerV1,
        _: <ZxdgOutputManagerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_region::WlRegion);
delegate_noop!(State: ignore ZwlrLayerShellV1);
delegate_noop!(State: ignore ZwpPointerConstraintsV1);
delegate_noop!(State: ignore ZwpLockedPointerV1);
delegate_noop!(State: ignore ZwpRelativePointerManagerV1);
delegate_noop!(State: ignore ZwpKeyboardShortcutsInhibitManagerV1);
delegate_noop!(State: ignore ZwpKeyboardShortcutsInhibitorV1);

/// Collects scroll deltas for one wl_pointer frame.
///
/// A frame may contain continuous `axis` events, discrete
/// `axis_value120` events, or both (in either order). We keep the latest
/// value for each axis per kind and emit one `MouseScroll` per axis when the
/// frame ends, preferring the higher-resolution value120 when present.
#[derive(Default)]
struct ScrollAccum {
    continuous: [Option<f64>; 2],
    value120: [Option<i32>; 2],
}

impl ScrollAccum {
    fn axis(&mut self, axis: u32, value: f64) {
        if let Some(slot) = self.continuous.get_mut(axis as usize) {
            *slot = Some(value);
        }
    }

    fn value120(&mut self, axis: u32, value120: i32) {
        if let Some(slot) = self.value120.get_mut(axis as usize) {
            *slot = Some(value120);
        }
    }

    fn finish(&mut self) -> Vec<(u32, f64)> {
        let mut out = Vec::new();
        for idx in 0..2 {
            let discrete = self.value120[idx].take();
            let continuous = self.continuous[idx].take();
            if let Some(value) = discrete.map(|v| v as f64).or(continuous) {
                out.push((idx as u32, value));
            }
        }
        out
    }

    fn clear(&mut self) {
        self.continuous = [None, None];
        self.value120 = [None, None];
    }
}

#[cfg(test)]
mod tests {
    use super::ScrollAccum;

    // Hyprland sends `axis` then `axis_value120` in the same frame. The
    // frame must emit exactly the value120 event, not both.
    #[test]
    fn axis_then_value120_emits_only_value120() {
        let mut s = ScrollAccum::default();
        s.axis(0, 15.0);
        s.value120(0, 120);
        assert_eq!(s.finish(), vec![(0, 120.0)]);
        assert!(s.finish().is_empty());
    }

    #[test]
    fn value120_before_axis_also_emits_only_value120() {
        let mut s = ScrollAccum::default();
        s.value120(0, -60);
        s.axis(0, -7.5);
        assert_eq!(s.finish(), vec![(0, -60.0)]);
    }

    #[test]
    fn continuous_axis_without_value120_is_used() {
        let mut s = ScrollAccum::default();
        s.axis(0, 12.5);
        assert_eq!(s.finish(), vec![(0, 12.5)]);
    }

    #[test]
    fn both_axes_are_emitted_independently() {
        let mut s = ScrollAccum::default();
        s.axis(1, 4.0);
        s.value120(0, 120);
        s.axis(0, 15.0);
        assert_eq!(s.finish(), vec![(0, 120.0), (1, 4.0)]);
    }

    #[test]
    fn a_frame_without_scroll_emits_nothing_and_does_not_leak() {
        let mut s = ScrollAccum::default();
        s.value120(0, 120);
        assert_eq!(s.finish(), vec![(0, 120.0)]);
        assert!(s.finish().is_empty());
    }

    #[test]
    fn clear_discards_unfinished_scroll() {
        let mut s = ScrollAccum::default();
        s.value120(0, 120);
        s.clear();
        assert!(s.finish().is_empty());
    }
}
