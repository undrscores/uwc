//! Which `monitor` section is whose. The name of a port is no name of a monitor: Linux numbers the ports of all video
//! cards together, in the order in which their drivers happen to load, so the HDMI-A-1 of today is the HDMI-A-2 of
//! tomorrow. A section may also have the name the monitor itself has, from its EDID.

use super::devices::MonitorConfig;

/// Who a monitor says it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The three letters of its maker ("DEL").
    pub make: String,
    pub model: String,
    /// Empty when it does not say.
    pub serial: String,
}

impl Identity {
    pub fn new(make: &str, model: &str, serial: &str) -> Identity {
        Identity { make: make.into(), model: model.into(), serial: serial.into() }
    }

    pub fn of_edid(edid: &[u8]) -> Option<Identity> {
        let base = edid.get(..128).filter(|b| b[..8] == [0, 255, 255, 255, 255, 255, 255, 0])?;
        // Three letters of five bits each, A is 1.
        let id = u16::from_be_bytes([base[8], base[9]]);
        let letter = |shift: u16| char::from(b'@' + (id >> shift & 31) as u8);
        let make: String = [letter(10), letter(5), letter(0)].into_iter().filter(char::is_ascii_uppercase).collect();
        // Four descriptors; those that are no timing begin with zeros and have a text up to a line end.
        let text = |kind: u8| {
            let all = base[54..126].as_chunks::<18>().0;
            let its = all.iter().find(|d| d[..3] == [0, 0, 0] && d[3] == kind)?;
            let line = its[5..].split(|b| *b == b'\n').next().unwrap_or_default();
            let line: String = line.iter().map(|b| if b.is_ascii_graphic() { char::from(*b) } else { ' ' }).collect();
            let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(line).filter(|l| !l.is_empty())
        };
        let model = text(0xfc).unwrap_or_else(|| format!("0x{:04X}", u16::from_le_bytes([base[10], base[11]])));
        let number = u32::from_le_bytes([base[12], base[13], base[14], base[15]]);
        let serial = text(0xff).or_else(|| (number != 0).then(|| number.to_string())).unwrap_or_default();
        Some(Identity { make, model, serial })
    }

    /// Its names in the config, the one that says most first.
    fn names(&self) -> Vec<String> {
        let short = format!("{} {}", self.make, self.model).trim().to_string();
        let full = format!("{short} {}", self.serial).trim().to_string();
        if full == short {
            vec![short]
        } else {
            vec![full, short]
        }
    }
}

/// The `monitor` sections, and which monitor is at which port now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Monitors {
    pub list: Vec<MonitorConfig>,
    /// A port, and a name of the monitor there that no other one has.
    known: Vec<(String, String)>,
}

impl Monitors {
    /// These are connected. Two that say the same of themselves have only the names of their ports. Whether that is
    /// anything new.
    pub fn learn(&mut self, all: &[(String, Identity)]) -> bool {
        let names: Vec<_> =
            all.iter().flat_map(|(port, who)| who.names().into_iter().map(|n| (port.clone(), n))).collect();
        let once = |name: &String| names.iter().filter(|(_, n)| n == name).count() == 1;
        let known: Vec<_> = names.iter().filter(|(_, n)| !n.is_empty() && once(n)).cloned().collect();
        std::mem::replace(&mut self.known, known.clone()) != known
    }

    /// The config was read again: the monitors are where they were.
    pub fn learn_from(&mut self, before: &Monitors) {
        self.known.clone_from(&before.known);
    }

    /// What the monitor at a port is best called in the config, if it has a name of its own.
    pub fn id_of(&self, port: &str) -> Option<&str> {
        self.known.iter().find(|(p, _)| p == port).map(|(_, n)| n.as_str())
    }

    /// The port that a name in the config means.
    pub fn port<'a>(&'a self, name: &'a str) -> &'a str {
        self.known.iter().find(|(_, n)| n == name).map_or(name, |(port, _)| port)
    }

    /// The section of the monitor at a port: what is said about the monitor goes over what is said about the port.
    fn find(&self, port: &str) -> Option<usize> {
        let own = self.known.iter().filter(|(p, _)| p == port).map(|(_, n)| n.as_str());
        own.chain([port]).find_map(|name| self.list.iter().position(|c| c.name == name))
    }

    pub fn get(&self, port: &str) -> Option<&MonitorConfig> {
        self.find(port).map(|i| &self.list[i])
    }

    /// The same, to change it while running.
    pub fn get_mut(&mut self, port: &str) -> &mut MonitorConfig {
        let i = self.find(port).unwrap_or_else(|| {
            self.list.push(MonitorConfig::new(port));
            self.list.len() - 1
        });
        &mut self.list[i]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_a_monitor_is() {
        let mut edid = vec![0u8; 128];
        edid[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        edid[8..16].copy_from_slice(&[0x10, 0xac, 0x34, 0x12, 0, 0, 0, 0]);
        assert_eq!(Identity::of_edid(&edid), Some(Identity::new("DEL", "0x1234", "")));
        edid[12] = 77;
        edid[72..77].copy_from_slice(&[0, 0, 0, 0xfc, 0]);
        edid[77..90].copy_from_slice(b"AW2725D\n     ");
        assert_eq!(Identity::of_edid(&edid), Some(Identity::new("DEL", "AW2725D", "77")));
        edid[90..95].copy_from_slice(&[0, 0, 0, 0xff, 0]);
        edid[95..108].copy_from_slice(b" 5X  Y\"\x01Z\nabc");
        assert_eq!(Identity::of_edid(&edid), Some(Identity::new("DEL", "AW2725D", "5X Y\" Z")));
        assert_eq!((Identity::of_edid(&edid[..127]), Identity::of_edid(&[0; 128])), (None, None));
    }

    #[test]
    fn the_section_of_a_monitor() {
        let at = |port: &str, who: &Identity| (port.to_string(), who.clone());
        let (dell, other) = (Identity::new("DEL", "AW2725D", "5X"), Identity::new("GSM", "LG TV", ""));
        let mut all = Monitors::default();
        for (i, name) in ["HDMI-A-1", "DEL AW2725D", "DP-1", "GSM LG TV"].iter().enumerate() {
            all.get_mut(name).scale = Some(i as f64);
        }
        let scale = |all: &Monitors, port: &str| all.get(port).and_then(|c| c.scale);
        assert_eq!((scale(&all, "HDMI-A-1"), scale(&all, "HDMI-A-2")), (Some(0.0), None), "nothing is known");
        assert!(all.learn(&[at("HDMI-A-1", &dell), at("DP-1", &other)]));
        assert!(!all.learn(&[at("HDMI-A-1", &dell), at("DP-1", &other)]));
        assert_eq!((scale(&all, "HDMI-A-1"), scale(&all, "DP-1")), (Some(1.0), Some(3.0)));
        assert_eq!((all.id_of("HDMI-A-1"), all.id_of("DP-1")), (Some("DEL AW2725D 5X"), Some("GSM LG TV")));
        // The port has another name after a restart.
        all.learn(&[at("HDMI-A-2", &dell)]);
        assert_eq!((scale(&all, "HDMI-A-1"), scale(&all, "HDMI-A-2")), (Some(0.0), Some(1.0)));
        assert_eq!(
            (all.port("DEL AW2725D 5X"), all.port("DEL AW2725D"), all.port("DP-1")),
            ("HDMI-A-2", "HDMI-A-2", "DP-1")
        );
        all.get_mut("HDMI-A-2").hdr = true;
        assert!(all.list[1].hdr && all.list.len() == 4, "changed where it is said");
        // The one with the serial number says more than the one without.
        all.get_mut("DEL AW2725D 5X").scale = Some(9.0);
        assert_eq!(scale(&all, "HDMI-A-2"), Some(9.0));
        // Two of the same: with a serial number they can be told apart, without only by their ports.
        let second = Identity::new("DEL", "AW2725D", "6Y");
        all.learn(&[at("HDMI-A-1", &dell), at("HDMI-A-2", &second), at("DP-1", &other), at("DP-2", &other)]);
        assert_eq!((scale(&all, "HDMI-A-1"), scale(&all, "HDMI-A-2")), (Some(9.0), None));
        assert_eq!((scale(&all, "DP-1"), scale(&all, "DP-2"), all.id_of("DP-2")), (Some(2.0), None, None));
    }
}
