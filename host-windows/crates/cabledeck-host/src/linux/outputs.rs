//! The desktop's monitors (wl_output + xdg-output), for diagnostics and pointer mapping.

use anyhow::{Context, Result};
use serde_json::{json, Value};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};

/// One monitor: compositor name (`eDP-1`), logical rectangle (left, top, right, bottom), pixels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Monitor {
    pub name: String,
    pub rect: (i32, i32, i32, i32),
    pub pixels: (i32, i32),
    pub mhz: i32,
}

/// KWin names the outputs it creates for screen casts `Virtual-<name>`.
pub fn is_virtual_display(name: &str) -> bool {
    name.starts_with("Virtual-")
}

/// Every monitor on the desktop; empty without a Wayland session.
pub fn monitors() -> Vec<Monitor> {
    query().unwrap_or_else(|e| {
        log::debug!("ekran listesi okunamadı: {e:#}");
        Vec::new()
    })
}

pub fn monitors_json(list: &[Monitor]) -> Value {
    Value::Array(
        list.iter()
            .map(|m| {
                json!({
                    "gdi": m.name,
                    "rc_monitor": [m.rect.0, m.rect.1, m.rect.2, m.rect.3],
                    "pixels": [m.pixels.0, m.pixels.1],
                    "hz": m.mhz as f64 / 1000.0,
                    "virtual": is_virtual_display(&m.name),
                })
            })
            .collect(),
    )
}

/// Bounding box of `list`: (left, top, right, bottom).
pub fn bounds(list: &[Monitor]) -> Option<(i32, i32, i32, i32)> {
    list.iter().map(|m| m.rect).reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

pub fn virtual_screen() -> Value {
    bounds(&monitors()).map_or(Value::Null, |b| json!([b.0, b.1, b.2, b.3]))
}

struct Query(Vec<Monitor>);

fn query() -> Result<Vec<Monitor>> {
    let conn = Connection::connect_to_env().context("Wayland bağlantısı")?;
    let (globals, mut queue) = registry_queue_init::<Query>(&conn)?;
    let qh = queue.handle();
    let manager: zxdg_output_manager_v1::ZxdgOutputManagerV1 = globals.bind(&qh, 2..=3, ()).context("xdg-output")?;
    let mut state = Query(Vec::new());
    for g in globals.contents().clone_list().iter().filter(|g| g.interface == "wl_output") {
        let i = state.0.len();
        state.0.push(Monitor::default());
        let output: wl_output::WlOutput = globals.registry().bind(g.name, g.version.min(4), &qh, i);
        manager.get_xdg_output(&output, &qh, i);
    }
    queue.roundtrip(&mut state)?;
    Ok(state.0)
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Query {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<zxdg_output_manager_v1::ZxdgOutputManagerV1, ()> for Query {
    fn event(_: &mut Self, _: &zxdg_output_manager_v1::ZxdgOutputManagerV1, _: zxdg_output_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_output::WlOutput, usize> for Query {
    fn event(s: &mut Self, _: &wl_output::WlOutput, e: wl_output::Event, i: &usize, _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_output::Event::Name { name } => s.0[*i].name = name,
            wl_output::Event::Mode { width, height, refresh, .. } => {
                s.0[*i].pixels = (width, height);
                s.0[*i].mhz = refresh;
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, usize> for Query {
    fn event(s: &mut Self, _: &zxdg_output_v1::ZxdgOutputV1, e: zxdg_output_v1::Event, i: &usize, _: &Connection, _: &QueueHandle<Self>) {
        let r = &mut s.0[*i].rect;
        match e {
            zxdg_output_v1::Event::LogicalPosition { x, y } => *r = (x, y, x + r.2 - r.0, y + r.3 - r.1),
            zxdg_output_v1::Event::LogicalSize { width, height } => *r = (r.0, r.1, r.0 + width, r.1 + height),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounding_box_spans_all_monitors() {
        let m = |rect| Monitor { rect, ..Default::default() };
        assert_eq!(bounds(&[]), None);
        assert_eq!(bounds(&[m((0, 0, 1920, 1080)), m((1920, -200, 4720, 1552))]), Some((0, -200, 4720, 1552)));
    }

    #[test]
    fn virtual_outputs_are_recognised_by_name() {
        assert!(is_virtual_display("Virtual-CableDeck"));
        assert!(!is_virtual_display("eDP-1"));
    }
}
