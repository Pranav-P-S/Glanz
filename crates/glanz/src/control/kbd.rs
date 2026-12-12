//! Keyboard backlight brightness through UPower (works for any laptop whose driver registers a
//! `*::kbd_backlight` LED; no password needed for the active user).

use zbus::blocking::{Connection, Proxy};
use zbus::proxy::CacheProperties;

pub struct Kbd {
    conn: Connection,
    pub max: i32,
}

fn proxy(conn: &Connection) -> zbus::Result<Proxy<'static>> {
    zbus::blocking::proxy::Builder::<Proxy>::new(conn)
        .destination("org.freedesktop.UPower")?
        .path("/org/freedesktop/UPower/KbdBacklight")?
        .interface("org.freedesktop.UPower.KbdBacklight")?
        .cache_properties(CacheProperties::No)
        .build()
}

impl Kbd {
    pub fn detect() -> Option<Self> {
        let conn = Connection::system().ok()?;
        let max = proxy(&conn).ok()?.call::<_, _, i32>("GetMaxBrightness", &()).ok()?;
        (max > 0).then_some(Self { conn, max })
    }

    pub fn get(&self) -> Option<i32> {
        proxy(&self.conn).ok()?.call::<_, _, i32>("GetBrightness", &()).ok()
    }

    pub fn set(&self, level: i32) -> Result<(), String> {
        proxy(&self.conn)
            .and_then(|p| p.call::<_, _, ()>("SetBrightness", &(level.clamp(0, self.max),)))
            .map_err(|e| format!("UPower refused: {e}"))
    }
}
