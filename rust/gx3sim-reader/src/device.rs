//! Canonical spellings of CPU bit and word devices.
pub struct Device<'a> {
    pub area: &'a str,
    pub address: u32,
    pub bit: bool,
    hex: bool,
}

impl Device<'_> {
    pub fn name(&self) -> String {
        self.name_at(self.address)
    }

    pub fn name_at(&self, address: u32) -> String {
        if self.hex {
            format!("{}{address:X}", self.area)
        } else {
            format!("{}{address}", self.area)
        }
    }
}

/// `D10Z2` as `D10` and the number of the index register that moves it.
pub fn indexed(raw: &str) -> Option<(Device<'_>, u32)> {
    let (base, register) = raw.rsplit_once('Z')?;
    if register.is_empty() || !register.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let base = parse(base).filter(|base| !matches!(base.area, "Z" | "V" | "DX" | "DY"))?;
    Some((base, register.parse().ok()?))
}

/// Resolve an uppercase plain device. Hexadecimal digits may begin with A–F.
pub fn parse(raw: &str) -> Option<Device<'_>> {
    const AREAS: &[&str] = &[
        "DX", "DY", "SB", "SW", "SD", "SM", "ZR", "X", "Y", "B", "W", "M", "L", "F", "V", "D", "R",
        "Z",
    ];
    for &area in AREAS {
        let Some(digits) = raw.strip_prefix(area) else {
            continue;
        };
        let hex = matches!(area, "X" | "Y" | "B" | "W" | "SB" | "SW" | "DX" | "DY");
        if digits.is_empty()
            || !digits.bytes().all(|digit| {
                if hex {
                    digit.is_ascii_hexdigit()
                } else {
                    digit.is_ascii_digit()
                }
            })
        {
            continue;
        }
        let address = u32::from_str_radix(digits, if hex { 16 } else { 10 }).ok()?;
        let bit = matches!(
            area,
            "X" | "Y" | "B" | "SB" | "DX" | "DY" | "M" | "L" | "F" | "V" | "SM"
        );
        return Some(Device {
            area,
            address,
            bit,
            hex,
        });
    }
    None
}
