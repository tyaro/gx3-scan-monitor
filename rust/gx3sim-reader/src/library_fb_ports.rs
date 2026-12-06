//! Formal rows of library FB models shared by the portable engines.
pub(crate) fn formals(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "COUNTER_FB_M" => &[
            "Coil",
            "Preset",
            "ValueIn",
            "ValueOut",
            "Status",
            "VarCounter",
        ],
        "CTD" => &["PV", "CV", "CD", "PREV_CD", "LD", "Q"],
        "CTD_E" => &["EN", "ENO", "PV", "CV", "CD", "PREV_CD", "LD", "Q"],
        "CTU" => &["PV", "CV", "CU", "PREV_CU", "R", "Q"],
        "CTUD" => &[
            "PV", "CV", "CU", "PREV_CU", "R", "CD", "PREV_CD", "LD", "QU", "QD",
        ],
        "CTUD_E" => &[
            "EN", "ENO", "PV", "CV", "CU", "PREV_CU", "R", "CD", "PREV_CD", "LD", "QU", "QD",
        ],
        "CTU_E" => &["EN", "ENO", "PV", "CV", "CU", "PREV_CU", "R", "Q"],
        "F_TRIG" => &["CLK", "Q", "PREV_CLK"],
        "F_TRIG_E" => &["EN", "ENO", "CLK", "Q", "PREV_CLK"],
        "RS" => &["S", "R1", "Q1"],
        "RS_E" => &["EN", "ENO", "S", "R1", "Q1"],
        "R_TRIG" => &["CLK", "Q", "PREV_CLK"],
        "R_TRIG_E" => &["EN", "ENO", "CLK", "Q", "PREV_CLK"],
        "SR" => &["S1", "R", "Q1"],
        "SR_E" => &["EN", "ENO", "S1", "R", "Q1"],
        "TIMER_100_FB_M" => &[
            "Coil", "Preset", "ValueIn", "ValueOut", "Status", "VarTimer",
        ],
        "TIMER_10_FB_M" => &[
            "Coil", "Preset", "ValueIn", "ValueOut", "Status", "VarTimer",
        ],
        "TIMER_CONTHFB_M" => &[
            "Coil",
            "Preset",
            "ValueIn",
            "ValueOut",
            "Status",
            "VarRetentiveTimer",
        ],
        "TIMER_CONT_FB_M" => &[
            "Coil",
            "Preset",
            "ValueIn",
            "ValueOut",
            "Status",
            "VarRetentiveTimer",
        ],
        "TIMER_HIGH_FB_M" => &[
            "Coil", "Preset", "ValueIn", "ValueOut", "Status", "VarTimer",
        ],
        "TIMER_LOW_FB_M" => &[
            "Coil", "Preset", "ValueIn", "ValueOut", "Status", "VarTimer",
        ],
        "TOF" => &["IN", "PT", "Q", "ET", "PREV_IN", "T_INS"],
        "TOF_E" => &["EN", "ENO", "IN", "PT", "Q", "ET", "PREV_IN", "T_INS"],
        "TOF_LOW_PX" => &["IN", "PT", "Q", "ET", "PREV_IN", "T_INS"],
        "TON" => &["IN", "PT", "Q", "ET", "PREV_IN", "T_INS"],
        "TON_E" => &["EN", "ENO", "IN", "PT", "Q", "ET", "PREV_IN", "T_INS"],
        "TP" => &["IN", "PT", "Q", "ET", "PREV_IN", "T_INS"],
        "TP_E" => &["EN", "ENO", "IN", "PT", "Q", "ET", "PREV_IN", "T_INS"],
        _ => return None,
    })
}
