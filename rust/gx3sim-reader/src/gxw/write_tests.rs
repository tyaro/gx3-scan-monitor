use super::write::write_bytes;
use super::*;
use serde_json::{json, Value};

/// What a project has of the CPU and its users, with values that GX Works2 would not
/// take: the tests have no project of GX Works2 to write into.
struct Empty {
    users: &'static str,
    security: &'static [u8],
    cpu: &'static str,
    /// The kind of the project (1 is the simple one), and whether it has labels.
    settings: [u32; 2],
}

const EMPTY: Empty = Empty {
    users: "false",
    security: b"",
    cpu: "Q04UDH",
    settings: [1, 1],
};

impl Empty {
    fn bytes(&self) -> Vec<u8> {
        let words = |words: &[u32]| {
            let words = words.iter().flat_map(|word| word.to_le_bytes());
            words.collect::<Vec<_>>()
        };
        let units = self.cpu.encode_utf16().chain([0]).collect::<Vec<_>>();
        let settings = [
            vec![0; 6],
            words(&[units.len() as u32]),
            units.iter().flat_map(|unit| unit.to_le_bytes()).collect(),
            words(&self.settings),
        ];
        let items = [
            ("Project.pji", settings.concat()),
            ("Param.wpa", b"parameters".to_vec()),
            ("OLD.Program.pou", b"of the empty project".to_vec()),
        ];
        let rows = items.iter().enumerate().map(|(index, (name, _))| {
            format!(
                "<D_Projectdata><iID>{index}</iID><szName>{name}</szName>\
                 <bScrapFlag>false</bScrapFlag><bStructuredStorage>true</bStructuredStorage>\
                 <iCreaterID>0</iCreaterID><ucProductType>1</ucProductType>\
                 <ucFolderType>1</ucFolderType><uiFolderNo>0</uiFolderNo>\
                 <ucReserve>0</ucReserve><ucFileType>1</ucFileType></D_Projectdata>"
            )
        });
        let list = format!("<r>{}</r>", rows.collect::<String>());
        let project = format!(
            "<r><D_Project><bUserManage>{}</bUserManage>\
             <dtCreateDate>2027-01-03T04:05:06.789+09:00</dtCreateDate></D_Project></r>",
            self.users
        );
        let items = items.into_iter().enumerate();
        let items = items.map(|(index, (_, bytes))| (index.to_string(), bytes));
        let streams = BTreeMap::from([
            ("projectdatalist.xml".to_owned(), list.into_bytes()),
            ("projectlist.xml".to_owned(), project.into_bytes()),
            ("Project.gd2".to_owned(), self.security.to_vec()),
            ("user.xml".to_owned(), b"<users/>".to_vec()),
            ("securitylevel.xml".to_owned(), b"<levels/>".to_vec()),
            (
                "_hdb".to_owned(),
                compound_write::write(&items.collect()).unwrap(),
            ),
        ]);
        compound_write::write(&streams).unwrap()
    }

    fn write(&self, input: &Value) -> Result<Vec<u8>> {
        write_bytes(
            &self.bytes(),
            &serde_json::from_value(input.clone()).unwrap(),
        )
    }

    fn refuses(&self, input: &Value, why: &str) {
        let error = self.write(input).unwrap_err();
        assert!(error.contains(why), "{error}");
    }
}

/// The items of a project by their names.
fn items(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let outer = Compound::new(bytes).unwrap();
    let data = outer.stream("_hdb").unwrap();
    let inner = Compound::new(&data).unwrap();
    catalog(&outer.stream("projectdatalist.xml").unwrap())
        .unwrap()
        .into_iter()
        .map(|(name, id)| (name, inner.stream(&id).unwrap()))
        .collect()
}

fn ladder(rows: &[&str]) -> Value {
    json!({"parts": [{"name": "MAIN", "ladder": rows}]})
}

fn without_source(project: &Project) -> Value {
    let mut value = serde_json::to_value(project).unwrap();
    value.as_object_mut().unwrap().remove("sha256");
    value
}

/// The parts that GX Works2 saved come out as the same bytes, but for the times and
/// for the mark of a part that was compiled.
#[test]
fn writes_the_bytes_of_gx_works2() {
    for sample in [
        &include_bytes!("../../../../samples/gxw-struct-fb.gxw")[..],
        include_bytes!("../../../../samples/gxw-labels.gxw"),
        include_bytes!("../../../../samples/gxw-ladder-labels.gxw"),
        include_bytes!("../../../../samples/gxw-ladder-basic.gxw"),
        include_bytes!("../../../../samples/gxw-ladder-forms.gxw"),
        include_bytes!("../../../../samples/gxw-ladder-ops.gxw"),
        include_bytes!("../../../../samples/gxw-ladder-process.gxw"),
        include_bytes!("../../../../samples/gxw-ladder-extra.gxw"),
        include_bytes!("../../../../samples/gxw-ladder-index.gxw"),
        include_bytes!("../../../../samples/gxw-ladder-devices.gxw"),
    ] {
        let project = read(sample).unwrap();
        let bytes = EMPTY.write(&without_source(&project)).unwrap();
        assert_eq!(
            without_source(&read(&bytes).unwrap()),
            without_source(&project)
        );

        let (theirs, ours) = (items(sample), items(&bytes));
        let mut compared = 0;
        for (name, theirs) in &theirs {
            let kinds = [BODY, LABELS, GLOBALS, STRUCTURE];
            if !kinds.iter().any(|kind| name.ends_with(kind)) {
                continue;
            }
            let (mut theirs, mut ours) = (theirs.clone(), ours[name].clone());
            assert_eq!(theirs.len(), ours.len(), "{name}");
            let size = theirs.len();
            for bytes in [&mut theirs, &mut ours] {
                bytes[0x1e..0x33].fill(0);
                if name.ends_with(LABELS) {
                    bytes[size - 24..size - 8].fill(0);
                }
            }
            let differs = theirs.iter().zip(&ours).position(|(a, b)| a != b);
            assert_eq!(differs, None, "{name}");
            compared += 1;
        }
        assert!(compared >= 2);
    }
}

/// The first number is what GX Works2 1.622 counted for a Q04UDH.
#[test]
fn counts_the_steps_of_gx_works2() {
    let expected = include_str!("expected/steps.txt");
    let rows = expected.lines().map(|line| line.split_once(' ').unwrap());
    let (steps, rows): (Vec<_>, Vec<_>) = rows.unzip();
    let bytes = EMPTY.write(&ladder(&[&rows[..], &["END"]].concat()));
    let project = read(&bytes.unwrap()).unwrap();
    let read = project.parts[0].ladder.as_ref().unwrap();
    for (index, (expected, row)) in steps.iter().zip(&rows).enumerate() {
        let steps = read[index + 1].step.unwrap() - read[index].step.unwrap();
        assert_eq!(steps.to_string(), *expected, "{row}");
    }
}

#[test]
fn replaces_the_programs_and_keeps_the_rest() {
    let input = json!({
        "parts": [
            {"name": "MAIN", "labels": [
                {"name": "fb1", "data_type": "FbCount", "class": "VAR"},
                {"name": "nA", "data_type": "INT", "class": "VAR", "comment": "数 <&>"},
            ], "st": "fb1(iRun := TRUE);\r\nnA := gCount;"},
            {"name": "SUB1", "ladder": ["LD X0A", "MOV K5 gCount", "$MOV \"A B\" D0", "END"]},
            {"name": "FbCount", "kind": "function_block", "labels": [
                {"name": "iRun", "data_type": "BOOL", "class": "VAR_INPUT"},
            ], "st": ""},
        ],
        "global_labels": [{"name": "Global1", "labels": [
            {"name": "gCount", "data_type": "INT", "class": "VAR_GLOBAL", "device": "D100"},
        ]}],
    });
    let bytes = EMPTY.write(&input).unwrap();
    let project = read(&bytes).unwrap();
    assert!(project.problems.is_empty(), "{:?}", project.problems);
    let names = project
        .parts
        .iter()
        .map(|part| (&part.name[..], part.kind.unwrap()));
    assert_eq!(
        names.collect::<Vec<_>>(),
        [
            ("MAIN", Kind::Program),
            ("SUB1", Kind::Program),
            ("FbCount", Kind::FunctionBlock)
        ]
    );
    let main = &project.parts[0];
    assert!(main.st.as_ref().unwrap().contains("nA := gCount;"));
    assert_eq!(main.labels.as_ref().unwrap()[1].comment, "数 <&>");
    let rows = project.parts[1].ladder.as_ref().unwrap();
    assert_eq!(
        rows[2].content,
        Content::Instruction {
            name: "$MOV".into(),
            operands: vec!["\"A B\"".into(), "D0".into()],
        }
    );
    let items = items(&bytes);
    assert_eq!(items["Param.wpa"], b"parameters");
    assert!(!items.contains_key("OLD.Program.pou"));
    let outer = Compound::new(&bytes).unwrap();
    assert_eq!(outer.stream("user.xml").unwrap(), b"<users/>");
}

#[test]
fn refuses_a_base_that_does_not_fit() {
    let input = ladder(&["LD X0", "OUT Y0", "END"]);
    let base = |users, security, settings| Empty {
        users,
        security,
        settings,
        ..EMPTY
    };
    base("true", b"", [1, 1]).refuses(&input, "ユーザ管理");
    base("false", b"x", [1, 1]).refuses(&input, "セキュリティチェック");
    base("false", b"", [1, 0]).refuses(&input, "ラベルを使用する");
    base("false", b"", [2, 1]).refuses(&input, "構造化プロジェクト");
}

#[test]
fn does_not_guess_the_steps_for_another_cpu() {
    for cpu in ["Q06PH", "Q04UDV", "L06", "FX3U/FX3UC"] {
        let other = Empty { cpu, ..EMPTY };
        other.refuses(&ladder(&["LD X0", "END"]), "この CPU では分かりません");
        // GX Works2 counts a row with a label by itself.
        let mut input = ladder(&["LD bA", "MOV K5 nA", "END"]);
        input["parts"][0]["labels"] = json!([
            {"name": "bA", "data_type": "BOOL", "class": "VAR"},
            {"name": "nA", "data_type": "INT", "class": "VAR"},
        ]);
        other.write(&input).unwrap();
    }
    for cpu in ["Q03UD", "Q06UDEH", "Q04UDH"] {
        let other = Empty { cpu, ..EMPTY };
        other.write(&ladder(&["LD X0", "END"])).unwrap();
    }
}

#[test]
fn refuses_what_it_cannot_write() {
    for (row, why) in [
        ("LD 知らない", "書けるデバイスの形でもありません"),
        ("MOV K5", "MOV"),
        ("MOV K70000 D0", "K70000"),
        ("LD D0.1Z1", "書けるデバイスの形でもありません"),
        ("LD K4U0\\G0", "書けるデバイスの形でもありません"),
        ("$MOV \"A D0", "閉じていません"),
    ] {
        EMPTY.refuses(&ladder(&[row, "END"]), why);
    }
    let part = |name: &str| json!({"name": name, "st": ""});
    let parts = |parts: &[Value]| json!({ "parts": parts });
    EMPTY.refuses(&parts(&[part("MAIN"), part("main")]), "重なっています");
    EMPTY.refuses(&parts(&[]), "プログラムが 1 つもありません");
    let hidden = json!({"name": "MAIN", "hidden": "password"});
    EMPTY.refuses(&parts(&[hidden]), "伏せられている");
    let unread = json!({"parts": [part("MAIN")], "problems": ["x"]});
    EMPTY.refuses(&unread, "読めなかった項目");
}

#[test]
fn packs_streams_of_every_size() {
    let sizes = [0, 1, 63, 64, 65, 4095, 4096, 4097, 100_000, 3_000_000];
    let streams = sizes
        .iter()
        .map(|&size| {
            let bytes = (0..size).map(|at| (at % 251) as u8);
            (format!("s{size}"), bytes.collect::<Vec<_>>())
        })
        .collect::<BTreeMap<_, _>>();
    let bytes = compound_write::write(&streams).unwrap();
    let file = Compound::new(&bytes).unwrap();
    for (name, bytes) in &streams {
        assert_eq!(file.stream(name).unwrap(), *bytes, "{name}");
    }
    let huge = BTreeMap::from([("a".to_owned(), vec![0; 8 << 20])]);
    assert!(compound_write::write(&huge).is_err());
}
