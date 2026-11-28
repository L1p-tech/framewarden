//! Detects the main display's refresh rate and VRR policy (KDE Plasma via kscreen-doctor).

use std::process::Command;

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

    /// Common VRR cap so the game never hits the refresh ceiling
    /// (refresh − refresh²/3600, e.g. 180 Hz → 171).
    pub fn vrr_cap(&self) -> u32 {
        let r = self.refresh;
        (r - r * r / 3600.0).floor().max(1.0) as u32
    }
}

pub fn detect() -> Option<Display> {
    let out = Command::new("kscreen-doctor").arg("-j").output().ok()?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

fn parse(json: &str) -> Option<Display> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let outputs = v.get("outputs")?.as_array()?;
    let main = outputs
        .iter()
        .filter(|o| o["enabled"].as_bool() == Some(true))
        .min_by_key(|o| o["priority"].as_u64().unwrap_or(u64::MAX))?;
    let mode_id = main.get("currentModeId")?;
    let refresh = main["modes"]
        .as_array()?
        .iter()
        .find(|m| m.get("id") == Some(mode_id))?["refreshRate"]
        .as_f64()?;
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
}
