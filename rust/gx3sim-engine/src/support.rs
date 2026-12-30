//! What the engine can run from the libraries of GX Works3: the functions and
//! the FBs it knows by name. Only registration is reported. A registered item
//! has not necessarily been compared with GX Works3 or with a PLC.
use gx3sim_ir::fbd::LibraryFb;

/// Instructions that ST calls by name. Both places that compile such a call,
/// as a statement and for its ENO, check this list in debug builds, so a call
/// that runs without being listed fails the tests.
pub const ST_INSTRUCTIONS: &[&str] = &[
    "ADRSET", "BIN", "BMOV", "DATERD", "DBL2FLT", "DI", "EI", "EMOVP", "FLT2INT", "FMOV", "GP_CONCLOSE",
    "GP_CONOPEN", "GP_SOCRCV", "GP_SOCSND", "INT2FLT", "OUT_C", "OUT_T", "PID", "PIDCONT", "PIDINIT",
    "PIDPRMW", "PIDRUN", "PIDSTOP", "PLS", "RST", "SET", "SWAP", "S_PIDCONT", "S_PIDINIT", "S_PIDPRMW",
    "S_PIDRUN", "S_PIDSTOP", "UDINT2DBL", "XCH",
];

pub fn st_instruction(name: &str) -> bool {
    ST_INSTRUCTIONS.iter().any(|known| known.eq_ignore_ascii_case(name))
}

/// The input types and the result type of each form of a standard function
/// that ST can call, written with the type codes of the compiled project.
pub fn st_function(name: &str) -> Vec<(Vec<&'static str>, &'static str)> {
    crate::st_expression::library_forms(name)
}

pub fn library_fb(name: &str) -> bool {
    // With no ports, a known FB stops at its first missing port.
    let definition = LibraryFb { table: String::new(), rows: Default::default() };
    crate::library_fb::Prepared::compile(name, &definition, "", &Default::default())
        .err()
        .is_some_and(|error| error.starts_with("library_formal_missing"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_functions_report_the_forms_the_trial_accepts() {
        assert_eq!(st_function("INT_TO_REAL"), [(vec!["A16"], "Ar32")]);
        assert_eq!(st_function("SEL"), [(vec!["Abl", "A16", "A16"], "A16")]);
        assert_eq!(st_function("DINT_TO_BCD"), [(vec!["A32"], "A16"), (vec!["A32"], "A32")]);
        assert_eq!(st_function("BCD_TO_STRING"), [(vec!["A16"], "Ass"), (vec!["A32"], "Ass")]);
        assert_eq!(st_function("GET_BOOL_ADDR"), [(vec!["Aba"], "Abl")]);
        assert_eq!(st_function("LEN"), [(vec!["Ass"], "A16"), (vec!["Awa"], "A16")]);
        assert_eq!(st_function("CONCAT_E"), [(vec!["Ass", "Ass"], "Ass"), (vec!["Awa", "Awa"], "Awa")]);
        assert_eq!(st_function("STRING_TO_INT"), [(vec!["Ass"], "A16")]);
        // Only the form with EN is registered.
        assert!(st_function("MOD").is_empty());
        assert_eq!(st_function("MOD_E"), [(vec!["A16", "A16"], "A16")]);
        assert!(st_function("GET_BOOL_ADDR_E").is_empty());
        assert!(st_function("NOT_A_FUNCTION").is_empty());
    }

    #[test]
    fn library_fbs_are_known_by_name() {
        for name in ["TON", "TON_E", "CTUD", "SR", "TIMER_CONTHFB_M", "TOF_LOW_PX"] {
            assert!(library_fb(name), "{name}");
        }
        for name in ["TON_10", "TOF_LOW", "TIMER_1_FB_M", "COUNTER_FB_M_E", "NOT_AN_FB"] {
            assert!(!library_fb(name), "{name}");
        }
    }

    #[test]
    fn listed_instructions_are_the_ones_the_compiler_names() {
        let source = [include_str!("st.rs"), include_str!("st_expression.rs")].concat();
        for name in ST_INSTRUCTIONS {
            assert!(source.contains(&format!("\"{name}\"")), "{name}");
        }
    }
}
