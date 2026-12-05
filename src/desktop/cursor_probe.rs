//! Where the pointer is, on a compositor that won't say (Sway). A client
//! learns the pointer's position only when it's over one of its own
//! surfaces, so the probe puts one there: a clear layer surface over every
//! output, above everything. A pointer motion of nothing through the
//! virtual pointer makes the compositor look again at what's under the
//! pointer, and it tells the probe where the pointer entered. Then the
//! connection closes and the surfaces go. A few ms, and the app under the
//! pointer sees it leave and come back.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    reexports::{
        client::{
            Connection, Proxy, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_output, wl_pointer::WlPointer, wl_seat, wl_shm, wl_surface},
        },
        protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface as _,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};

use super::capture::wait;
use crate::geometry::Point;

/// How long finding the pointer may take, connecting included.
const TIMEOUT: Duration = Duration::from_millis(300);

/// Where the pointer is, in global logical pixels.
pub fn locate() -> Result<Point> {
    let until = Instant::now() + TIMEOUT;
    let conn = super::wayland()?;
    let (globals, mut queue) = registry_queue_init::<Probe>(&conn)?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor")?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).context("the compositor has no layer-shell")?;
    let manager: ZwlrVirtualPointerManagerV1 = globals
        .bind(&qh, 1..=2, Quiet)
        .context("the compositor has no virtual pointer (zwlr_virtual_pointer_v1)")?;
    let mut probe = Probe {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh).context("wl_shm")?,
        surfaces: Vec::new(),
        entered: None,
    };
    // Two round trips: the first lists outputs and seats, the second
    // brings their places and capabilities.
    queue.roundtrip(&mut probe)?;
    queue.roundtrip(&mut probe)?;
    let seat = probe.seats.seats().next().context("no seat")?;
    let _pointer = probe
        .seats
        .get_pointer(&qh, &seat)
        .context("the seat has no pointer")?;
    for output in probe.outputs.outputs() {
        let Some(info) = probe.outputs.info(&output) else {
            continue;
        };
        let layer = layer_shell.create_layer_surface(
            &qh,
            compositor.create_surface(&qh),
            Layer::Overlay,
            Some("wayhint-probe"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        let (x, y) = info.logical_position.unwrap_or(info.location);
        probe.surfaces.push(Surface {
            layer,
            origin: Point::new(x, y),
            size: None,
        });
    }
    wait(&conn, &mut queue, &mut probe, until, |p| {
        p.surfaces.iter().all(|s| s.size.is_some())
    })
    .context("placing the pointer probe")?;
    // Transparent: a fresh buffer is all zeros.
    let mut buffers = Vec::new();
    for surface in &probe.surfaces {
        let (w, h) = surface.size.unwrap_or_default();
        let (w, h) = (i32::try_from(w)?, i32::try_from(h)?);
        let mut pool = SlotPool::new(usize::try_from(w * h * 4)?, &probe.shm)?;
        let (buffer, _) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)?;
        let wl = surface.layer.wl_surface();
        buffer.attach_to(wl)?;
        wl.damage_buffer(0, 0, w, h);
        wl.commit();
        buffers.push((pool, buffer));
    }
    let nudge = manager.create_virtual_pointer(Some(&seat), &qh, Quiet);
    nudge.motion(0, 0.0, 0.0);
    nudge.frame();
    wait(&conn, &mut queue, &mut probe, until, |p| {
        p.entered.is_some()
    })
    .context("finding the pointer")?;
    nudge.destroy();
    probe.entered.context("finding the pointer")
}

struct Probe {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    shm: Shm,
    surfaces: Vec<Surface>,
    /// Where the pointer entered a probe surface, globally.
    entered: Option<Point>,
}

/// A probe surface over one output.
struct Surface {
    layer: LayerSurface,
    /// The output's top-left corner, globally.
    origin: Point,
    /// Its size, once the compositor says: the output's.
    size: Option<(u32, u32)>,
}

/// User data for objects with no events: the virtual pointer.
struct Quiet;

impl<I: Proxy> Dispatch2<I, Probe> for Quiet {
    fn event(&self, _: &mut Probe, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<Probe>) {}
}

impl PointerHandler for Probe {
    #[allow(clippy::cast_possible_truncation)] // positions are far inside i32
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if !matches!(event.kind, PointerEventKind::Enter { .. }) {
                continue;
            }
            let on = self
                .surfaces
                .iter()
                .find(|s| s.layer.wl_surface() == &event.surface);
            if let Some(surface) = on {
                let (x, y) = event.position;
                self.entered = Some(Point::new(
                    surface.origin.x + x.floor() as i32,
                    surface.origin.y + y.floor() as i32,
                ));
            }
        }
    }
}

impl LayerShellHandler for Probe {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {}

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(surface) = self.surfaces.iter_mut().find(|s| &s.layer == layer) {
            surface.size = Some(configure.new_size);
        }
    }
}

impl CompositorHandler for Probe {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for Probe {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl SeatHandler for Probe {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        _: Capability,
    ) {
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        _: Capability,
    ) {
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl ShmHandler for Probe {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Probe {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_registry!(Probe);
smithay_client_toolkit::delegate_dispatch2!(Probe);
