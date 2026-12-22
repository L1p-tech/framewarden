//! Detects the main display's refresh rate, and on KDE Plasma its VRR policy
//! (via kscreen-doctor). Windows reports the refresh rate of the primary
//! display but not whether VRR is on.

#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub name: String,
    pub refresh: f64,
    /// None when the desktop does not report it.
    pub vrr: Option<bool>,
}

impl Display {
    pub fn hz(&self) -> u32 {
        self.refresh.round() as u32
    }

    /// Common VRR cap (NVIDIA Reflex / Blur Busters formula: `refresh − refresh²/3600`,
    /// e.g. 60 Hz → 59, 144 Hz → 138, 180 Hz → 171). The quadratic term reserves a
    /// roughly constant fraction of a millisecond of headroom across refresh rates
    /// so frame-time jitter stays inside the VRR window instead of hitting V-Sync.
    pub fn vrr_cap(&self) -> u32 {
        let r = self.refresh;
        (r - r * r / 3600.0).floor().max(1.0) as u32
    }
}

#[cfg(unix)]
pub fn detect() -> Option<Display> {
    let out = std::process::Command::new("kscreen-doctor").arg("-j").output().ok()?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(windows)]
pub fn detect() -> Option<Display> {
    use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
    mode.dmSize = size_of::<DEVMODEW>() as u16;
    if unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) } == 0 {
        return None;
    }
    // 0 and 1 stand for the hardware's default rate.
    let hz = mode.dmDisplayFrequency;
    (hz > 1).then(|| Display { name: "Main display".to_owned(), refresh: hz as f64, vrr: None })
}

#[cfg_attr(windows, allow(dead_code))]
fn parse(json: &str) -> Option<Display> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let outputs = v.get("outputs")?.as_array()?;
    let main = outputs
        .iter()
        .filter(|o| o["enabled"].as_bool() == Some(true))
        // Priority 1 is the primary display; 0 means none was set.
        .min_by_key(|o| o["priority"].as_u64().filter(|p| *p > 0).unwrap_or(u64::MAX))?;
    let mode_id = main.get("currentModeId")?;
    let refresh = main["modes"]
        .as_array()?
        .iter()
        .find(|m| m.get("id") == Some(mode_id))?["refreshRate"]
        .as_f64()
        .filter(|r| r.is_finite() && *r > 0.0)?;
    // kscreen vrrPolicy: 0 = never, 1 = always, 2 = automatic
    let vrr = main.get("vrrPolicy").and_then(|p| p.as_u64()).map(|p| p != 0);
    Some(Display { name: main["name"].as_str().unwrap_or("Display").to_owned(), refresh, vrr })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_primary_output() {
        let json = r#"{"outputs":[
            {"name":"DP-3","enabled":true,"priority":2,"currentModeId":"a","vrrPolicy":0,"modes":[{"id":"a","refreshRate":100.0}]},
            {"name":"DP-2","enabled":true,"priority":1,"currentModeId":"b","vrrPolicy":2,"modes":[{"id":"c","refreshRate":60.0},{"id":"b","refreshRate":180.002}]}
        ]}"#;
        let d = parse(json).unwrap();
        assert_eq!(d.name, "DP-2");
        assert_eq!(d.hz(), 180);
        assert_eq!(d.vrr, Some(true));
        assert_eq!(d.vrr_cap(), 171);
    }

    #[test]
    fn priority_zero_is_not_primary() {
        let json = r#"{"outputs":[
            {"name":"HDMI-1","enabled":true,"priority":0,"currentModeId":"a","modes":[{"id":"a","refreshRate":60.0}]},
            {"name":"DP-1","enabled":true,"priority":1,"currentModeId":"b","modes":[{"id":"b","refreshRate":144.0}]}
        ]}"#;
        assert_eq!(parse(json).unwrap().name, "DP-1");
    }

    #[test]
    fn rejects_invalid_refresh_rate() {
        let json = r#"{"outputs":[{"name":"DP-1","enabled":true,"priority":1,"currentModeId":"a","modes":[{"id":"a","refreshRate":0.0}]}]}"#;
        assert_eq!(parse(json), None);
    }
}
