//! How many steps an instruction takes in a Universal model of MELSEC-Q.
//!
//! GX Works2 takes the numbers as they are in a row without a label, and a wrong one
//! goes into the code for the CPU. The rules here are the ones of 4,671 rows that
//! GX Works2 1.622 counted for a Q04UDH. Other models count in another way.

/// How much room an operand takes.
#[derive(Clone, Copy, PartialEq)]
enum Reach {
    Plain,
    /// `K4M0`: whether it is whole words from a multiple of 16, in one word and in two.
    Digits {
        word: bool,
        double: bool,
    },
    /// `ZR0` and `U3E0\G10000`.
    Near,
    /// `@D0`, `U0\G0`, `J1\W0` and `BL0\S0`.
    Far,
    /// A label that the compiler gives a place.
    Later,
}

const LOGIC: [&str; 4] = ["AND", "OR", "XOR", "XNR"];

fn reach(operand: &str) -> Reach {
    if operand.is_empty() {
        return Reach::Later;
    }
    if operand.starts_with('@') {
        return Reach::Far;
    }
    if operand.contains('\\') {
        return if operand.starts_with("U3E") {
            Reach::Near
        } else {
            Reach::Far
        };
    }
    if operand.starts_with("ZR") {
        return Reach::Near;
    }
    digits(operand).unwrap_or(Reach::Plain)
}

fn digits(operand: &str) -> Option<Reach> {
    let rest = operand.strip_prefix('K')?;
    let (count, device) = rest.split_at(rest.find(|letter: char| !letter.is_ascii_digit())?);
    let count = count.parse::<u32>().ok()?;
    let name = [
        "SM", "SB", "DX", "DY", "X", "Y", "M", "L", "F", "V", "B", "S",
    ];
    let name = name.iter().find(|name| device.starts_with(**name))?;
    let radix = match *name {
        "X" | "Y" | "B" | "SB" | "DX" | "DY" => 16,
        _ => 10,
    };
    // An index at the end is no digit, and is never whole. Nor are the steps of an SFC.
    let whole = u32::from_str_radix(&device[name.len()..], radix)
        .is_ok_and(|number| number % 16 == 0 && *name != "S");
    Some(Reach::Digits {
        word: whole && count == 4,
        double: whole && count == 8,
    })
}

/// The words of a constant that are more than one.
fn constant(operand: &str, name: &str, double: bool) -> usize {
    if let Some(text) = operand.strip_prefix('"') {
        let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(text.trim_end_matches('"'));
        return bytes.len().div_ceil(2);
    }
    let rest = operand.get(1..).unwrap_or_default();
    match operand.chars().next() {
        Some('E') if rest.starts_with(|first: char| first == '-' || first.is_ascii_digit()) => {
            if name == "EDMOV" {
                3
            } else {
                1
            }
        }
        Some('K')
            if rest
                .trim_start_matches('-')
                .bytes()
                .all(|byte| byte.is_ascii_digit()) =>
        {
            usize::from(double)
        }
        Some('H') => usize::from(double),
        _ => 0,
    }
}

/// An instruction that has a shorter form for plain operands.
struct Short {
    /// Whether each operand is of two words.
    double: [bool; 3],
    /// The last operand can be a file register.
    near_result: bool,
}

fn short(name: &str, count: usize) -> Option<Short> {
    let of = |double| {
        Some(Short {
            double,
            near_result: false,
        })
    };
    let (one, two) = ([false; 3], [true; 3]);
    match (count, name) {
        (2, "MOV") => Some(Short {
            double: one,
            near_result: true,
        }),
        (2, "DMOV" | "EMOV") => Some(Short {
            double: two,
            near_result: true,
        }),
        (2, "CML" | "BCD" | "BIN") => of(one),
        (2, "DCML" | "DBCD" | "DBIN" | "DINT" | "DFLT") => of(two),
        (2, "INT") => of([true, false, false]),
        (2, "FLT") => of([false, true, false]),
        (3, "+" | "-") => of(one),
        (3, "*" | "/") => of([false, false, true]),
        (3, "D+" | "D-" | "D*" | "D/" | "E+" | "E-" | "E*") => of(two),
        (3, _) => match name.split_at_checked(1)? {
            ("W", rest) if LOGIC.contains(&rest) => of(one),
            ("D", rest) if LOGIC.contains(&rest) => of(two),
            _ => None,
        },
        _ => None,
    }
}

/// The last operand is read and written in one.
fn in_place(name: &str, count: usize) -> bool {
    match count {
        1 => matches!(name, "INC" | "DINC" | "DEC" | "DDEC"),
        2 => {
            matches!(name, "+" | "-" | "D+" | "D-" | "E+" | "E-")
                || name
                    .strip_prefix(['W', 'D'])
                    .is_some_and(|rest| LOGIC.contains(&rest))
        }
        _ => false,
    }
}

fn contact(name: &str) -> Option<usize> {
    Some(match name {
        "LD" | "LDI" | "LDP" | "LDF" | "AND" | "ANI" | "ANDP" | "ANDF" | "OR" | "ORI" | "ORP"
        | "ORF" | "OUT" | "SET" | "RST" => 1,
        "LDPI" | "LDFI" => 3,
        "ANDPI" | "ANDFI" | "ORPI" | "ORFI" => 4,
        _ => return None,
    })
}

fn numbered(operand: &str, names: &[&str]) -> bool {
    names.iter().any(|name| {
        operand
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with(|first: char| first.is_ascii_digit()))
    })
}

/// The steps of an instruction that is in the table of the names. A label is given as
/// its device, or as nothing when it has none: GX Works2 counts such a row again when
/// it compiles, and has the number from here until then.
pub(super) fn count(name: &str, operands: &[&str]) -> usize {
    let count = operands.len();
    let reaches = operands.iter().map(|operand| reach(operand));
    let reaches = reaches.collect::<Vec<_>>();
    if let (Some(steps), [operand]) = (contact(name), operands) {
        let written = matches!(name, "OUT" | "SET" | "RST");
        return match reaches[0] {
            Reach::Far => steps + 2,
            Reach::Near | Reach::Later => steps + 1,
            _ if name == "RST" && numbered(operand, &["T", "C"]) => 4,
            _ if numbered(operand, &["DX", "DY", "BL"]) => steps + 1,
            _ if written && numbered(operand, &["F", "S"]) => 2,
            _ => steps,
        };
    }
    let extended = reaches
        .iter()
        .filter(|reach| matches!(reach, Reach::Near | Reach::Far));
    let extended = extended.count();
    match name {
        "OUT" | "OUTH" => {
            return 4 + match reaches.last() {
                Some(Reach::Far) => 2,
                Some(Reach::Near) => 1,
                _ => 0,
            }
        }
        "EGP" | "EGF" | "MCR" | "PAGE" => return 1,
        "MC" => return 2,
        _ => {}
    }
    // `LDP` and the like are contacts, so that a `P` here is only the pulse.
    let name = name.strip_suffix('P').unwrap_or(name);
    let compare = ["LDD", "ANDD", "ORD"].iter().any(|head| {
        name.strip_prefix(head)
            .is_some_and(|rest| rest.starts_with(['=', '<', '>']))
    });
    let double = compare
        || matches!(
            name,
            "D+" | "D-" | "D*" | "D/" | "DMOV" | "DCML" | "DBCD" | "DBIN"
        )
        || name
            .strip_prefix('D')
            .is_some_and(|rest| LOGIC.contains(&rest));
    let constants = operands
        .iter()
        .map(|operand| constant(operand, name, double));
    // `@ZR0` and `@U3\G0` need the room of both.
    let both = operands.iter().filter(|operand| {
        operand.starts_with("@ZR") || operand.starts_with('@') && operand.contains('\\')
    });
    let more = extended + both.count() + constants.sum::<usize>();
    let whole = |reach: &Reach, two: bool| match reach {
        Reach::Plain | Reach::Near => true,
        Reach::Digits { word, double } => {
            if two {
                *double
            } else {
                *word
            }
        }
        Reach::Far | Reach::Later => false,
    };
    if let Some(short) = short(name, count) {
        let fits = reaches.iter().zip(short.double);
        let fits = fits.into_iter().all(|(reach, double)| whole(reach, double));
        if fits && (short.near_result || reaches.last() != Some(&Reach::Near)) {
            return count + more;
        }
    }
    let steps = count + 1 + more;
    let sources = &reaches[..count.saturating_sub(1)];
    if in_place(name, count)
        && reaches.last() == Some(&Reach::Near)
        && sources
            .iter()
            .all(|reach| whole(reach, name.starts_with(['D', 'E'])))
    {
        return steps + 2;
    }
    steps
}
