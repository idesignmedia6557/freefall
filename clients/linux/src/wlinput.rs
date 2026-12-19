//! Drive-mode input on Wayland compositors without the RemoteDesktop portal
//! (Hyprland, Sway, river): the pointer through `zwlr_virtual_pointer_v1`,
//! positioned over the output layout that `xdg-output` reports, and keys
//! through `wtype` (`zwp_virtual_keyboard_v1`), one run per batch.
//!
//! Only the companion app turns drive mode on, after the user allowed
//! keyboard and mouse control; the terminal client still refuses it.

use std::process::{Command, Stdio};
use std::time::Instant;

use freefall_client_core::backend::Input;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};
use wayland_protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1, zwlr_virtual_pointer_v1};

use crate::input::{self, Op};
use crate::keysyms;

/// Logical rectangles of the outputs, by output.
#[derive(Default)]
struct State {
    outputs: Vec<[i32; 4]>,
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

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        i: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let r = &mut state.outputs[*i];
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => (r[0], r[1]) = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => (r[2], r[3]) = (width, height),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: zxdg_output_manager_v1::ZxdgOutputManagerV1);
delegate_noop!(State: zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1);
delegate_noop!(State: zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1);

/// The bounding box of all outputs: `[x, y, width, height]`.
pub fn layout(outputs: &[[i32; 4]]) -> Option<[i32; 4]> {
    let live: Vec<&[i32; 4]> = outputs.iter().filter(|r| r[2] > 0 && r[3] > 0).collect();
    let x0 = live.iter().map(|r| r[0]).min()?;
    let y0 = live.iter().map(|r| r[1]).min()?;
    let x1 = live.iter().map(|r| r[0] + r[2]).max()?;
    let y1 = live.iter().map(|r| r[1] + r[3]).max()?;
    Some([x0, y0, x1 - x0, y1 - y0])
}

pub struct VirtualInput {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    pointer: zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    axis_discrete: bool,
    layout: [i32; 4],
    start: Instant,
}

impl VirtualInput {
    pub fn connect() -> Result<VirtualInput, String> {
        let wtype = Command::new("wtype")
            .arg("-s")
            .arg("1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !wtype.is_ok_and(|s| s.success()) {
            return Err("keyboard and mouse control on this desktop needs wtype (install the wtype package)".into());
        }
        let conn = Connection::connect_to_env().map_err(|e| format!("Wayland: {e}"))?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| format!("Wayland: {e}"))?;
        let qh = queue.handle();
        let manager: zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 =
            globals.bind(&qh, 1..=2, ()).map_err(|_| {
                "this desktop has no virtual pointer (zwlr_virtual_pointer_v1): mouse control is not available"
                    .to_string()
            })?;
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).map_err(|e| format!("Wayland seat: {e}"))?;
        let xdg: zxdg_output_manager_v1::ZxdgOutputManagerV1 = globals
            .bind(&qh, 2..=3, ())
            .map_err(|_| "this desktop has no xdg-output: Freefall cannot place the pointer".to_string())?;
        let mut state = State::default();
        let registry = globals.registry();
        for g in globals.contents().clone_list() {
            if g.interface == "wl_output" {
                let out: wl_output::WlOutput = registry.bind(g.name, g.version.min(4), &qh, ());
                xdg.get_xdg_output(&out, &qh, state.outputs.len());
                state.outputs.push([0; 4]);
            }
        }
        queue.roundtrip(&mut state).map_err(|e| format!("Wayland: {e}"))?;
        let layout = layout(&state.outputs).ok_or("no screen reported its size")?;
        let axis_discrete = manager.version() >= 2;
        let pointer = manager.create_virtual_pointer(Some(&seat), &qh, ());
        conn.flush().map_err(|e| format!("Wayland: {e}"))?;
        Ok(VirtualInput {
            conn,
            queue,
            state,
            pointer,
            axis_discrete,
            layout,
            start: Instant::now(),
        })
    }

    fn now(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn pointer_op(&mut self, op: &Op) -> Result<(), String> {
        let t = self.now();
        let [lx, ly, lw, lh] = self.layout;
        match *op {
            Op::Motion { x, y } => {
                let px = (x - lx as f64).clamp(0.0, (lw - 1) as f64).round() as u32;
                let py = (y - ly as f64).clamp(0.0, (lh - 1) as f64).round() as u32;
                self.pointer.motion_absolute(t, px, py, lw as u32, lh as u32);
            }
            Op::Button { button, press } => {
                let state = if press {
                    wl_pointer::ButtonState::Pressed
                } else {
                    wl_pointer::ButtonState::Released
                };
                self.pointer.button(t, keysyms::evdev_button(button) as u32, state);
            }
            Op::Scroll { x_button, count } => {
                let axis = if x_button >= 6 {
                    wl_pointer::Axis::HorizontalScroll
                } else {
                    wl_pointer::Axis::VerticalScroll
                };
                let steps = if x_button == 4 || x_button == 6 {
                    -(count as i32)
                } else {
                    count as i32
                };
                if self.axis_discrete {
                    self.pointer.axis_source(wl_pointer::AxisSource::Wheel);
                    self.pointer.axis_discrete(t, axis, steps as f64 * 15.0, steps);
                } else {
                    self.pointer.axis(t, axis, steps as f64 * 15.0);
                }
            }
            Op::Key { .. } | Op::Sleep { .. } => return Ok(()),
        }
        self.pointer.frame();
        self.conn.flush().map_err(|e| format!("Wayland: {e}"))?;
        // Answer pings and keep the queue drained.
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| format!("Wayland: {e}"))?;
        Ok(())
    }
}

/// `wtype` arguments for a run of key presses, releases and pauses.
pub fn wtype_args(ops: &[Op]) -> Vec<String> {
    let mut args = Vec::new();
    for op in ops {
        match *op {
            Op::Key { keysym, press } => {
                args.push(if press { "-P" } else { "-p" }.to_string());
                args.push(format!("{keysym:#x}"));
            }
            // wtype refuses a zero pause.
            Op::Sleep { ms } if ms > 0 => {
                args.push("-s".into());
                args.push(ms.to_string());
            }
            _ => {}
        }
    }
    args
}

fn run_wtype(ops: &[Op]) -> Result<(), String> {
    if ops.is_empty() {
        return Ok(());
    }
    let out = Command::new("wtype")
        .args(wtype_args(ops))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run wtype: {e}"))?;
    let err = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() || err.contains("Unknown key") {
        return Err(format!("keyboard input failed: {}", err.trim()));
    }
    Ok(())
}

impl Input for VirtualInput {
    fn name(&self) -> &'static str {
        "wayland-virtual-input"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if mode != Mode::Drive {
            return input::ElementsOnly.post(events, mode, target);
        }
        // Keys run through wtype in order; a pointer step first finishes the
        // keys before it (a pause between pointer steps just sleeps).
        let mut keys: Vec<Op> = Vec::new();
        for op in input::ops(events)? {
            match op {
                Op::Key { .. } => keys.push(op),
                Op::Sleep { ms } if keys.is_empty() => std::thread::sleep(std::time::Duration::from_millis(ms)),
                Op::Sleep { .. } => keys.push(op),
                _ => {
                    run_wtype(&std::mem::take(&mut keys))?;
                    self.pointer_op(&op)?;
                }
            }
        }
        run_wtype(&keys)?;
        Ok("hid-events")
    }

    fn can_open(&self) -> bool {
        true
    }

    fn open(&mut self, name: &str) -> Result<&'static str, String> {
        crate::launch::open(name)
    }
}

impl Drop for VirtualInput {
    fn drop(&mut self) {
        self.pointer.destroy();
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a real Wayland desktop: `cargo test -p freefall-linux -- --ignored connects`.
    /// Connects and reads the layout; posts nothing.
    #[test]
    #[ignore]
    fn connects_to_this_desktop() {
        let v = VirtualInput::connect().unwrap();
        eprintln!("layout {:?}, discrete axis {}", v.layout, v.axis_discrete);
        assert!(v.layout[2] > 0 && v.layout[3] > 0);
    }

    #[test]
    fn the_layout_spans_every_screen() {
        assert_eq!(layout(&[[0, 0, 1920, 1080]]), Some([0, 0, 1920, 1080]));
        assert_eq!(
            layout(&[[0, 0, 1920, 1080], [1920, -200, 1280, 1024]]),
            Some([0, -200, 3200, 1280])
        );
        assert_eq!(layout(&[[0, 0, 0, 0]]), None, "an output that sent no size");
        assert_eq!(layout(&[]), None);
    }

    #[test]
    fn keys_and_pauses_become_one_wtype_run() {
        let ops = [
            Op::Key {
                keysym: 0xffeb,
                press: true,
            },
            Op::Key {
                keysym: 0xffeb,
                press: false,
            },
            Op::Sleep { ms: 300 },
            Op::Sleep { ms: 0 },
            Op::Key {
                keysym: 0x61,
                press: true,
            },
            Op::Key {
                keysym: 0x61,
                press: false,
            },
        ];
        assert_eq!(
            wtype_args(&ops),
            ["-P", "0xffeb", "-p", "0xffeb", "-s", "300", "-P", "0x61", "-p", "0x61"]
        );
    }
}
