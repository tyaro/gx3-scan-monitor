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
    } else if contains(KEYWORDS, &name) || contains(BARE_DEVICES, &name) {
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
