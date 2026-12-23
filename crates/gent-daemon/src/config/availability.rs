//! Node-local preference for future web connector placement and Inbox host preference.
use super::*;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    /// Neutral unless this machine looks like a laptop.
    #[default]
    Auto,
    Always,
    Occasional,
}

impl Config {
    pub fn availability(&self) -> Result<Availability> {
        match self.extra.get("availability") {
            None => Ok(Availability::Auto),
            Some(value) => value
                .as_str()
                .context("availability must be a string")?
                .parse(),
        }
    }

    pub fn set_availability(&mut self, value: Availability) -> Result<()> {
        self.extra
            .insert("availability".into(), toml::Value::try_from(value)?);
        Ok(())
    }
}

impl std::str::FromStr for Availability {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "occasional" => Ok(Self::Occasional),
            _ => bail!("availability must be auto, always or occasional"),
        }
    }
}

impl Availability {
    /// Only cache the hardware hint. Explicit preferences bypass detection.
    pub fn effective(self) -> Self {
        static LAPTOP: OnceLock<bool> = OnceLock::new();
        self.resolve(|| *LAPTOP.get_or_init(laptop))
    }

    fn resolve(self, is_laptop: impl FnOnce() -> bool) -> Self {
        match self {
            Self::Auto if is_laptop() => Self::Occasional,
            other => other,
        }
    }
}

#[cfg(target_os = "linux")]
fn laptop() -> bool {
    linux_laptop(Path::new("/sys/class"))
}

#[cfg(any(target_os = "linux", test))]
fn linux_laptop(class: &Path) -> bool {
    // SMBIOS portable, laptop, notebook, sub-notebook, convertible, detachable.
    if let Ok(chassis) = fs::read_to_string(class.join("dmi/id/chassis_type")) {
        match chassis.trim() {
            "8" | "9" | "10" | "14" | "31" | "32" => return true,
            "1" | "2" | "" => {} // Other or unknown.
            _ => return false,
        }
    }
    // Some machines have no DMI. Ignore peripheral batteries and UPS devices.
    let Ok(supplies) = fs::read_dir(class.join("power_supply")) else {
        return false;
    };
    supplies.flatten().any(|entry| {
        let path = entry.path();
        entry.file_name().as_encoded_bytes().starts_with(b"BAT")
            && fs::read_to_string(path.join("type")).is_ok_and(|s| s.trim() == "Battery")
            && !fs::read_to_string(path.join("scope")).is_ok_and(|s| s.trim() == "Device")
    })
}

#[cfg(target_os = "macos")]
fn laptop() -> bool {
    // Recent Mac model identifiers no longer distinguish MacBooks. The internal
    // battery is listed even on AC, separately from any attached UPS.
    std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .env_clear()
        .env("LC_ALL", "C")
        .output()
        .is_ok_and(|output| output.status.success() && mac_internal_battery(&output.stdout))
}

#[cfg(any(target_os = "macos", test))]
fn mac_internal_battery(output: &[u8]) -> bool {
    output
        .split(|&b| b == b'\n')
        .any(|line| line.trim_ascii_start().starts_with(b"-InternalBattery-"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn laptop() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use Availability::*;

    #[test]
    fn availability_is_local_and_survives_stale_projections() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("node");
        let mut stale = initialize(&home, "test").unwrap();
        assert_eq!(stale.availability().unwrap(), Auto);
        for (choice, name) in [
            (Always, "always"),
            (Occasional, "occasional"),
            (Auto, "auto"),
        ] {
            edit_local(&home, |cfg| cfg.set_availability(choice)).unwrap();
            save(&home, &stale).unwrap();
            stale = load(&home).unwrap();
            assert_eq!(stale.extra["availability"].as_str(), Some(name));
            assert_eq!(stale.availability().unwrap(), choice);
            assert_eq!(stale.version, 1);
        }
        edit_local(&home, |cfg| {
            cfg.extra.remove("availability");
            Ok(())
        })
        .unwrap();
        save(&home, &stale).unwrap();
        assert!(!load(&home).unwrap().extra.contains_key("availability"));
    }

    #[test]
    fn invalid_availability_is_rejected_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("node");
        initialize(&home, "test").unwrap();
        let original = fs::read(path(&home)).unwrap();
        for value in ["true", "'sometimes'", "'Always'", "{ always = {} }"] {
            let result = edit_local(&home, |cfg| {
                cfg.extra = toml::from_str(&format!("availability = {value}"))?;
                Ok(())
            });
            assert!(result.unwrap_err().to_string().contains("availability"));
            assert_eq!(fs::read(path(&home)).unwrap(), original);
        }
    }

    #[test]
    fn only_auto_uses_the_laptop_hint() {
        assert_eq!(Auto.resolve(|| true), Occasional);
        assert_eq!(Auto.resolve(|| false), Auto);
        for choice in [Always, Occasional] {
            assert_eq!(choice.resolve(|| panic!("unexpected detection")), choice);
        }
    }

    #[test]
    fn linux_checks_chassis_then_system_batteries() {
        let root = tempfile::tempdir().unwrap();
        let class = root.path();
        assert!(!linux_laptop(class));
        let battery = class.join("power_supply/BAT0");
        fs::create_dir_all(&battery).unwrap();
        fs::write(battery.join("type"), "UPS\n").unwrap();
        assert!(!linux_laptop(class));
        fs::write(battery.join("scope"), "Device\n").unwrap();
        fs::write(battery.join("type"), "Battery\n").unwrap();
        assert!(!linux_laptop(class));
        fs::write(battery.join("scope"), "System\n").unwrap();
        assert!(linux_laptop(class));
        let dmi = class.join("dmi/id");
        fs::create_dir_all(&dmi).unwrap();
        fs::write(dmi.join("chassis_type"), "3\n").unwrap();
        assert!(!linux_laptop(class));
        fs::remove_dir_all(battery).unwrap();
        for chassis in [8, 9, 10, 14, 31, 32] {
            fs::write(dmi.join("chassis_type"), format!("{chassis}\n")).unwrap();
            assert!(linux_laptop(class));
        }
    }

    #[test]
    fn mac_checks_for_an_internal_battery_even_on_ac_power() {
        assert!(mac_internal_battery(
            b"Now drawing from 'AC Power'\n -InternalBattery-0 (id=123)\t100%"
        ));
        assert!(!mac_internal_battery(
            b"Now drawing from 'AC Power'\n -UPS-0\t100%"
        ));
        assert!(!mac_internal_battery(b""));
    }
}
