//! Name checks for the GX3 generation workflow.
use super::{Node, Result};
use std::collections::HashSet;
use std::sync::OnceLock;

// Common IEC names and MELSEC instructions used in this workflow. GX Works3
// remains the authority for model-specific instructions and libraries.
const KEYWORDS: &str = "
    ABS ACOS ADD AND ANY ARRAY ASIN AT ATAN BOOL BY BYTE CASE CONCAT CONSTANT
    CONTINUE COS COUNTER CTD CTU CTUD DATE DATE_AND_TIME DELETE DINT DIV DO DT
    DWORD ELSE ELSIF END END_CASE END_FOR END_FUNCTION END_FUNCTION_BLOCK
    END_IF END_PROGRAM END_REPEAT END_STRUCT END_TYPE END_VAR END_WHILE EN ENO
    EQ EXIT EXP FALSE FB FIND FOR FUNCTION FUNCTION_BLOCK FUN GE GT IF INSERT
    INT LE LEFT LEN LIMIT LINT LN LOG LREAL LT LWORD MAX MID MIN MOD MOV MOVE
    MUL MUX NE NEG NOP NOT OF OR POW PROGRAM REAL REPEAT REPLACE RESOURCE
    RETAIN RETURN RIGHT ROL ROR RST R_TRIG SEL SET SHL SHR SIN SINT SQRT STRING
    STRUCT SUB SUM TAN TASK THEN TIME TIME_OF_DAY TIMER TO TOD TOF TON TP TRUE TYPE UDINT
    UINT ULINT UNTIL USINT VAR VAR_ACCESS VAR_CONSTANT VAR_EXTERNAL VAR_GLOBAL
    VAR_INPUT VAR_IN_OUT VAR_OUTPUT WHILE WORD WSTRING XOR
    カウンタ タイマ ロングカウンタ ロングタイマ 積算タイマ ポインタ ビット 文字列 時間 単精度実数 倍精度実数
";

// The other data type names of the manual (SH-081214, appendix 4), for labels and data names.
const DATA_TYPES: &str = "
    ANY16 ANY16_ARRAY ANY16_OR_STRING_SINGLE ANY16_S ANY16_S_ARRAY ANY16_U ANY16_U_ARRAY
    ANY32 ANY32_ARRAY ANY32_S ANY32_S_ARRAY ANY32_U ANY32_U_ARRAY
    ANY64 ANY64_ARRAY ANY64_S ANY64_S_ARRAY ANY64_U ANY64_U_ARRAY
    ANYBIT_ARRAY ANYREAL_32 ANYREAL_64 ANYSTRING_DOUBLE ANYSTRING_DOUBLE_ARRAY
    ANYSTRING_SINGLE ANYSTRING_SINGLE_ARRAY ANYWORD_ARRAY
    ANY_BIT ANY_BITADDR ANY_BOOL ANY_BOOL_OR_POINTER ANY_DATE ANY_DERIVED ANY_DT
    ANY_ELEMENTARY ANY_ELEMENTARY_IEC ANY_INT ANY_MAGNITUDE ANY_NUM ANY_REAL
    ANY_REAL_32_ARRAY ANY_REAL_64_ARRAY ANY_REAL_ARRAY ANY_SIGNED ANY_SIMPLE
    ANY_STRING ANY_STRING_ARRAY ANY_STRUCT ANY_TM ANY_UNSIGNED ANY_WORDADDR
    BDEVICE BIT_ARRAY BODY_CCE BODY_FBD BODY_IL BODY_LD BODY_SFC BODY_ST
    DINT_ARRAY DUMMYDEVICE END_BODY END_PARAMETER_SECTION INT_ARRAY KBIT16 KBIT32 KBIT64
    LCOUNTER LINT_ARRAY LONGCOUNTER LONGRETENTIVETIMER LONGTIMER LREAL_ARRAY
    LRETENTIVETIMER LTIMER NONE PARAMETER_SECTION PARAM_FILE_PATH POINTER REAL_ARRAY
    RETENTIVETIMER STRING_ARRAY STRUCT_ARRAY STRUCT_MEMBER TIME2 TIME_ARRAY
    UDINT_DWORD UDINT_DWORD_ARRAY UINT_WORD UINT_WORD_ARRAY ULINT_LWORD ULINT_LWORD_ARRAY
    UNKNOWN WDEVICE WSTRING_ARRAY ロング積算タイマ
";

// The other classes, IEC words and bare devices of the same table. The manual lets some data
// names be one of these, without saying which, so they are for labels only.
const LABEL_WORDS: &str = "
    VAR_EXTERNAL_CONSTANT VAR_EXTERNAL_RETAIN VAR_GLOBAL_CONSTANT VAR_GLOBAL_RETAIN
    VAR_GLOBAL_SAFE_TO_STD VAR_GLOBAL_STD_TO_SAFE VAR_INPUT_RETAIN VAR_IN_EXT
    VAR_OUTPUT_RETAIN VAR_PUBLIC VAR_PUBLIC_RETAIN VAR_RETAIN
    ACTION ANDN CAL CALC CONFIGURATION END_ACTION END_CONFIGURATION END_RESOURCE END_STEP
    END_TRANSITION EXPT FROM F_EDGE F_TRIG INITIAL_STEP INTERVAL JMP JMPC JMPCN LD LDN ON
    ORN R1 READ_ONLY READ_WRITE RETC RS R_EDGE S1 SINGLE SR STEP STN TRANSITION WITH XORN
    LSTC LSTN LSTS LTC LTN LTS
";

// Bare device mnemonics and the forms that only collide with an address.
const BARE_DEVICES: &str = "
    A B BL C CC CN CS D DX DY E F FD FX FY H I J K L LC LCC LCN LCS LST LT LZ
    M N P PH R RD S SB SD SM ST SW T TC TN TR TS U V VD W X Y Z ZR ZZ
";
const DECIMAL_DEVICES: &str = "
    BL C CC CN CS FD G GLP HG LC LCC LCN LCS LLP LSC LSN LSS LST LSTC LSTN LSTS LT
    LTC LTN LTS LZ RD SC SN SS ST STC STN STS SZ T TC TN TS
";
const HEX_NETWORK_DEVICES: &str = "FX FY RX RY RWR RWW";
const WINDOWS_FILE_NAMES: &str = "
    AUX CLOCK$ CON END_MARK NUL PRN COM1 COM2 COM3 COM4 COM5 COM6 COM7 COM8 COM9
    LPT1 LPT2 LPT3 LPT4 LPT5 LPT6 LPT7 LPT8 LPT9
";

// Instructions of the CPU that the table of compared instructions leaves out.
const MORE_INSTRUCTIONS: &str = "FEND LEDR NEXT NOPLF PHASERST RET STOP";

/// The instructions, standard functions and standard FBs whose values were compared with GX Works3.
fn instructions() -> &'static HashSet<String> {
    static NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        #[derive(serde::Deserialize)]
        struct Table {
            rows: Vec<Row>,
        }
        #[derive(serde::Deserialize)]
        struct Row {
            name: String,
        }
        let table: Table = serde_json::from_str(include_str!("../../../gx3sim/src/instruction_evidence.json"))
            .expect("valid instruction evidence");
        let more = MORE_INSTRUCTIONS.split_ascii_whitespace().map(String::from);
        table.rows.into_iter().map(|row| row.name).chain(more).collect()
    })
}

fn contains(words: &str, name: &str) -> bool {
    words.split_ascii_whitespace().any(|word| word == name)
}

fn address_in(areas: &str, name: &str, is_digit: fn(u8) -> bool) -> bool {
    areas.split_ascii_whitespace().any(|area| {
        name.strip_prefix(area)
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(is_digit))
    })
}

fn collision(raw: &str, data_name: bool) -> Option<&'static str> {
    let name = raw.to_ascii_uppercase();
    if data_name && contains(WINDOWS_FILE_NAMES, &name) {
        Some("Windowsの予約ファイル名")
    } else if contains(KEYWORDS, &name)
        || contains(DATA_TYPES, &name)
        || contains(BARE_DEVICES, &name)
        || !data_name && contains(LABEL_WORDS, &name)
    {
        Some("MELSEC / IECの予約語")
    } else if crate::device::parse(&name).is_some()
        || address_in(DECIMAL_DEVICES, &name, |digit| digit.is_ascii_digit())
        || address_in(HEX_NETWORK_DEVICES, &name, |digit| {
            digit.is_ascii_hexdigit()
        })
    {
        Some("MELSECのデバイス番地")
    } else if !data_name && instructions().contains(&name) {
        // The manual lets some data names be instructions, without saying which.
        Some("MELSECの命令・汎用FUN・汎用FBの名前")
    } else {
        None
    }
}

pub(super) fn check(root: &Node) -> Result<()> {
    let mut errors = Vec::new();
    let mut inspect = |node: &Node, location: &str, data_name: bool| -> Result<()> {
        let name = node.attr("name")?;
        if let Some(reason) = collision(name, data_name) {
            errors.push(format!("{location}:「{name}」は{reason}と衝突します"));
        }
        Ok(())
    };

    let namespace = root.required("Types")?.required("GlobalNamespace")?;
    for data_type in namespace.all("DataTypeDecl") {
        let location = format!("DataTypeDecl {} / Member", data_type.attr("name")?);
        for spec in data_type.all("UserDefinedTypeSpec") {
            for member in spec.all("Member") {
                inspect(member, &location, false)?;
            }
        }
    }
    for pou in namespace.children.iter().filter(|node| !node.metadata()) {
        if !matches!(pou.tag.as_str(), "Program" | "FunctionBlock" | "Function") {
            continue;
        }
        let name = pou.attr("name")?;
        let location = format!("{} {name}", pou.tag);
        inspect(pou, &location, true)?;
        for section in pou
            .children
            .iter()
            .filter(|node| matches!(node.tag.as_str(), "Vars" | "TempVars"))
            .chain(
                pou.all("Parameters")
                    .flat_map(|section| section.children.iter())
                    .filter(|node| !node.metadata()),
            )
        {
            let section_path = format!("{location} / {}", section.tag);
            for variable in section.all("Variable") {
                inspect(variable, &section_path, false)?;
            }
        }
        for data in pou.all("AddData").flat_map(|section| section.all("Data")) {
            let tag = match data.attrs.get("name").map(String::as_str) {
                Some("http://www.mitsubishielectric.com/xml/FbPouFile") => "FbPouFile",
                Some("http://www.mitsubishielectric.com/xml/FunPouFile") => "FunPouFile",
                _ => continue,
            };
            inspect(data.required(tag)?, &format!("{location} / {tag}"), true)?;
        }
    }
    for config in root.required("Instances")?.all("Configuration") {
        for variable in config.all("GlobalVars").flat_map(|section| section.all("Variable")) {
            inspect(variable, "GlobalVars", false)?;
        }
        for resource in config.all("Resource") {
            let name = resource.attr("name")?;
            for variable in resource.all("GlobalVars").flat_map(|section| section.all("Variable")) {
                inspect(variable, &format!("Resource {name} / GlobalVars"), false)?;
            }
            inspect(resource, &format!("Resource {name}"), true)?;
            for instance in resource.all("ProgramInstance") {
                inspect(
                    instance,
                    &format!("Resource {name} / ProgramInstance"),
                    true,
                )?;
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "GX3生成用のPLCopen XMLに予約名があります\n{}",
            errors.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_declarations_without_rejecting_types_instructions_or_operands() {
        let source = r#"
<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <Types><GlobalNamespace>
    <FunctionBlock name="ExampleFb">
      <Parameters><InputVars>
        <Variable name="A"><Type><TypeName>INT</TypeName></Type></Variable>
        <Variable name="b"><Type><TypeName>BOOL</TypeName></Type></Variable>
      </InputVars></Parameters>
    </FunctionBlock>
    <Program name="ExampleProgram">
      <Vars><Variable name="d100"><Type><TypeName>INT</TypeName></Type></Variable></Vars>
      <MainBody><BodyContent xsi:type="FBD"><Network>
        <FbdObject xsi:type="DataSource" identifier="D100" />
        <FbdObject xsi:type="Block" typeName="ADD" />
      </Network></BodyContent></MainBody>
    </Program>
  </GlobalNamespace></Types>
  <Instances><Configuration name="Example">
    <Resource name="con"><ProgramInstance name="ExampleProgram" typeName="pou" /></Resource>
  </Configuration></Instances>
</Project>"#;
        let error = check(&super::super::xml(source.as_bytes()).unwrap()).unwrap_err();
        for detail in [
            "InputVars:「A」",
            "InputVars:「b」",
            "Vars:「d100」",
            "Resource con:「con」",
        ] {
            assert!(error.contains(detail), "{error}");
        }
        assert_eq!(error.lines().count(), 5);
        let corrected = source
            .replace(r#"name="A""#, r#"name="InputA""#)
            .replace(r#"name="b""#, r#"name="InputB""#)
            .replace(r#"name="d100""#, r#"name="RegisterValue""#)
            .replace(r#"name="con""#, r#"name="ExampleFile""#);
        check(&super::super::xml(corrected.as_bytes()).unwrap()).unwrap();
    }

    #[test]
    fn keeps_numeric_suffix_rules_and_file_only_names_distinct() {
        assert!(collision("RX", false).is_none());
        assert_eq!(collision("rx1a", false), Some("MELSECのデバイス番地"));
        assert_eq!(collision("Zr300", false), Some("MELSECのデバイス番地"));
        assert!(collision("RxStatus", false).is_none());
        assert!(collision("con", false).is_none());
        // GX Works3 refused the first two as labels and took the others.
        assert!(collision("カウンタ", false).is_some() && collision("時間", false).is_some());
        assert!(collision("ワード", false).is_none() && collision("整数", false).is_none());
        assert_eq!(collision("con", true), Some("Windowsの予約ファイル名"));
    }

    #[test]
    fn a_label_cannot_be_named_after_the_sum_instruction() {
        let source = |name: &str| {
            format!(
                r#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10"><Types><GlobalNamespace><Program name="Report"><Vars><Variable name="{name}"><Type><TypeName>INT</TypeName></Type></Variable></Vars></Program></GlobalNamespace></Types><Instances><Configuration name="Example" /></Instances></Project>"#
            )
        };
        let error = check(&super::super::xml(source("Sum").as_bytes()).unwrap()).unwrap_err();
        assert!(error.contains("「Sum」"), "{error}");
        check(&super::super::xml(source("SumUp").as_bytes()).unwrap()).unwrap();
    }

    #[test]
    fn a_label_cannot_be_named_after_an_instruction() {
        // GX Works3 refused each of these as a label.
        for name in ["bOn", "sIn", "vaL", "eVal", "dSum", "From", "Stop"] {
            assert!(collision(name, false).is_some(), "{name}");
        }
        for name in ["bOnline", "nVal", "SumValue"] {
            assert!(collision(name, false).is_none(), "{name}");
        }
        // A data name may be one, so it is left to GX Works3.
        assert!(collision("VAL", true).is_none());
    }

    #[test]
    fn the_other_words_of_the_manual_are_reserved() {
        for name in ["Action", "step", "On", "Transition", "var_Public", "ltn"] {
            assert_eq!(collision(name, false), Some("MELSEC / IECの予約語"), "{name}");
            // Some data names may be one of these.
            assert!(collision(name, true).is_none(), "{name}");
        }
        for name in ["None", "Pointer", "any16", "ロング積算タイマ"] {
            assert!(collision(name, false).is_some() && collision(name, true).is_some(), "{name}");
        }
        for name in ["ActionNo", "Step1", "bStep", "On1", "NoneLeft"] {
            assert!(collision(name, false).is_none(), "{name}");
        }
    }

    #[test]
    fn structure_members_follow_the_rules_for_labels() {
        let source = |names: &[&str]| {
            let members: String = names
                .iter()
                .map(|name| format!(r#"<Member name="{name}"><Type><TypeName>INT</TypeName></Type></Member>"#))
                .collect();
            format!(
                r#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><Types><GlobalNamespace><DataTypeDecl name="MIX"><UserDefinedTypeSpec xsi:type="StructTypeSpec">{members}</UserDefinedTypeSpec></DataTypeDecl></GlobalNamespace></Types><Instances><Configuration name="Example" /></Instances></Project>"#
            )
        };
        // GX Works3 refused these five as members and took the names of the second list.
        let refused = ["A", "B", "C", "R", "Stop"];
        let error = check(&super::super::xml(source(&refused).as_bytes()).unwrap()).unwrap_err();
        for name in refused {
            assert!(error.contains(&format!("DataTypeDecl MIX / Member:「{name}」")), "{error}");
        }
        assert_eq!(error.lines().count(), 6);
        let taken = ["ValA", "Go", "Halt", "Row", "Marks", "On1", "Last"];
        check(&super::super::xml(source(&taken).as_bytes()).unwrap()).unwrap();
    }

    #[test]
    fn global_labels_are_checked_too() {
        let source = |name: &str| {
            format!(
                r#"<Project xmlns="www.iec.ch/public/TC65SC65BWG7TF10"><Types><GlobalNamespace /></Types><Instances><Configuration name="Example"><Resource name="MAIN"><GlobalVars><Variable name="{name}"><Type><TypeName>INT</TypeName></Type></Variable></GlobalVars></Resource><GlobalVars><Variable name="{name}"><Type><TypeName>INT</TypeName></Type></Variable></GlobalVars></Configuration></Instances></Project>"#
            )
        };
        let error = check(&super::super::xml(source("vaL").as_bytes()).unwrap()).unwrap_err();
        assert!(error.contains("Resource MAIN / GlobalVars:「vaL」"), "{error}");
        assert_eq!(error.lines().count(), 3);
        check(&super::super::xml(source("nVal").as_bytes()).unwrap()).unwrap();
    }
}
