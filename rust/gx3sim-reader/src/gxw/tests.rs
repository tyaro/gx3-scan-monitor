use super::*;

const STRUCT_FB: &[u8] = include_bytes!("../../../../samples/gxw-struct-fb.gxw");
const LABEL_FORMS: &[u8] = include_bytes!("../../../../samples/gxw-labels.gxw");
/// GX Works2 writes no CSV of a ladder with labels: the rows up to the block are the
/// ones on its screen, and the block is as it is saved.
const LADDER_LABELS: &[u8] = include_bytes!("../../../../samples/gxw-ladder-labels.gxw");
/// Ladders and their rows as GX Works2 writes them out in its own CSV. Only the zero
/// before a letter differs: it has `H0F0F` and `X0A` there, and `HF0F` and `XA` here.
const LADDERS: [(&[u8], &str); 7] = [
    (
        include_bytes!("../../../../samples/gxw-ladder-basic.gxw"),
        include_str!("expected/basic.txt"),
    ),
    (
        include_bytes!("../../../../samples/gxw-ladder-forms.gxw"),
        include_str!("expected/forms.txt"),
    ),
    (
        include_bytes!("../../../../samples/gxw-ladder-ops.gxw"),
        include_str!("expected/ops.txt"),
    ),
    (
        include_bytes!("../../../../samples/gxw-ladder-process.gxw"),
        include_str!("expected/process.txt"),
    ),
    (
        include_bytes!("../../../../samples/gxw-ladder-extra.gxw"),
        include_str!("expected/extra.txt"),
    ),
    (
        include_bytes!("../../../../samples/gxw-ladder-index.gxw"),
        include_str!("expected/index.txt"),
    ),
    (
        include_bytes!("../../../../samples/gxw-ladder-devices.gxw"),
        include_str!("expected/devices.txt"),
    ),
];

type Streams = BTreeMap<String, Vec<u8>>;

const END: u32 = 0xffff_fffe;
const SECTOR: usize = 512;

/// Sectors of one size and the table that chains them.
struct Sectors {
    size: usize,
    data: Vec<u8>,
    table: Vec<u32>,
}

impl Sectors {
    fn new(size: usize) -> Self {
        Self {
            size,
            data: Vec::new(),
            table: Vec::new(),
        }
    }

    /// The first sector of the bytes.
    fn put(&mut self, bytes: &[u8]) -> u32 {
        if bytes.is_empty() {
            return END;
        }
        let first = self.table.len() as u32;
        let count = bytes.len().div_ceil(self.size) as u32;
        self.table.extend((1..count).map(|next| first + next));
        self.table.push(END);
        self.data.extend_from_slice(bytes);
        self.data.resize(self.table.len() * self.size, 0);
        first
    }
}

fn little(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn set(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn compound(streams: &Streams) -> Vec<u8> {
    let (mut file, mut mini) = (Sectors::new(SECTOR), Sectors::new(64));
    let entry = |name: &str, kind: u8, right: u32, child: u32, first: u32, size: usize| {
        let mut entry = name
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let length = entry.len() as u16 + 2;
        entry.resize(128, 0);
        entry[64..66].copy_from_slice(&length.to_le_bytes());
        entry[66] = kind;
        set(&mut entry, 68, u32::MAX);
        set(&mut entry, 72, right);
        set(&mut entry, 76, child);
        set(&mut entry, 116, first);
        set(&mut entry, 120, size as u32);
        entry
    };
    let mut entries = Vec::new();
    for (index, (name, bytes)) in streams.iter().enumerate() {
        let right = if index + 1 < streams.len() {
            index as u32 + 2
        } else {
            u32::MAX
        };
        let place = if bytes.len() < 4096 {
            &mut mini
        } else {
            &mut file
        };
        let first = place.put(bytes);
        entries.extend(entry(name, 2, right, u32::MAX, first, bytes.len()));
    }
    let place = file.put(&mini.data);
    let mut directory = entry("Root Entry", 5, u32::MAX, 1, place, mini.data.len());
    directory.extend(entries);
    let directory = file.put(&directory);
    let mini_table = file.put(&little(&mini.table));
    let mut tables = 1;
    while file.table.len() + tables > tables * SECTOR / 4 {
        tables += 1;
    }
    let first = file.table.len() as u32;
    file.table.extend(std::iter::repeat_n(0xffff_fffd, tables));
    file.table.resize(tables * SECTOR / 4, u32::MAX);

    let mut head = vec![0; 76];
    head[..8].copy_from_slice(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]);
    set(&mut head, 24, 0x0003_003e);
    set(&mut head, 28, 0x0009_fffe);
    set(&mut head, 32, 6);
    set(&mut head, 44, tables as u32);
    set(&mut head, 48, directory);
    set(&mut head, 56, 4096);
    set(&mut head, 60, mini_table);
    set(&mut head, 68, END);
    head.extend(little(&(first..first + tables as u32).collect::<Vec<_>>()));
    head.resize(SECTOR, 0xff);
    [head, file.data, little(&file.table)].concat()
}

fn managed(value: &str) -> String {
    format!("<bUserManage>{value}</bUserManage>")
}

/// A project of items made here, by their names.
struct Made {
    items: Vec<(String, Vec<u8>)>,
    /// What is in the row of the project.
    settings: String,
    scrapped: &'static str,
    security: Vec<u8>,
}

impl Made {
    fn from(sample: &[u8]) -> Self {
        let outer = Compound::new(sample).unwrap();
        let data = outer.stream("_hdb").unwrap();
        let inner = Compound::new(&data).unwrap();
        let items = catalog(&outer.stream("projectdatalist.xml").unwrap()).unwrap();
        Self {
            items: items
                .into_iter()
                .map(|(name, id)| (name, inner.stream(&id).unwrap()))
                .collect(),
            settings: managed("false"),
            scrapped: "",
            security: Vec::new(),
        }
    }

    fn item(&mut self, name: &str) -> &mut Vec<u8> {
        let found = self.items.iter_mut().find(|(item, _)| item == name);
        &mut found.unwrap().1
    }

    fn bytes(&self) -> Vec<u8> {
        let rows = self.items.iter().enumerate().map(|(index, (name, _))| {
            format!(
                "<D_Projectdata><iID>{index}</iID><szName>{name}</szName>\
                 <bScrapFlag>{}</bScrapFlag></D_Projectdata>",
                self.scrapped == name
            )
        });
        let list = format!("<r>{}</r>", rows.collect::<String>());
        let settings = format!("<r><D_Project>{}</D_Project></r>", self.settings);
        let inner = self
            .items
            .iter()
            .enumerate()
            .map(|(index, (_, bytes))| (index.to_string(), bytes.clone()))
            .collect();
        compound(&BTreeMap::from([
            ("projectdatalist.xml".to_owned(), list.into_bytes()),
            ("projectlist.xml".to_owned(), settings.into_bytes()),
            ("Project.gd2".to_owned(), self.security.clone()),
            ("_hdb".to_owned(), compound(&inner)),
        ]))
    }

    fn read(&self) -> Project {
        read(&self.bytes()).unwrap()
    }
}

/// The list of the passwords, as (block, bytes in place of a password).
fn locks(blocks: &[(&str, usize)]) -> Vec<u8> {
    let mut bytes = little(&[u32::MAX, 1, blocks.len() as u32]);
    for &(name, size) in blocks {
        let mark = if size > 1 { 0x8000_0000 } else { 0 };
        bytes.extend(little(&[size as u32 | mark]));
        bytes.extend(vec![0; size + 16]);
        bytes.extend(little(&[name.len() as u32 * 2 + 1]));
        bytes.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        bytes.extend([0; 17]);
    }
    bytes
}

fn part<'a>(project: &'a Project, name: &str) -> &'a Part {
    project.parts.iter().find(|part| part.name == name).unwrap()
}

fn nothing_shown(part: &Part, hidden: Hidden) {
    assert_eq!(part.hidden, Some(hidden));
    assert!(part.language.is_none() && part.st.is_none());
    assert!(part.ladder.is_none() && part.labels.is_none());
}

#[test]
fn reads_programs_fbs_and_structures() {
    let project = read(STRUCT_FB).unwrap();
    assert!(project.problems.is_empty(), "{:?}", project.problems);
    assert!(!project.user_management && !project.security_check);
    let (program, fb) = (part(&project, "POU_01"), part(&project, "FbCount"));
    assert_eq!((program.used_as_fb, fb.used_as_fb), (false, true));
    assert_eq!(fb.language, Some(Language::St));
    assert!(fb
        .st
        .as_ref()
        .unwrap()
        .contains("ioItem.nNo := ioItem.nNo + 1;"));
    let labels = fb.labels.as_ref().unwrap();
    let labels = labels
        .iter()
        .map(|label| (&*label.class, &*label.name, &*label.data_type))
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            ("VAR_INPUT", "iRun", "BOOL"),
            ("VAR_INPUT", "iStep", "INT"),
            ("VAR_OUTPUT", "oCnt", "DINT"),
            ("VAR_OUTPUT", "oDone", "BOOL"),
            ("VAR_IN_OUT", "ioItem", "stItem"),
            ("VAR", "nIdx", "INT"),
            ("VAR", "bOld", "BOOL"),
        ]
    );
    // One structure and an array of them, which have forms of their own.
    let types = program
        .labels
        .as_ref()
        .unwrap()
        .iter()
        .map(|label| &*label.data_type);
    let types = types.collect::<Vec<_>>();
    assert!(types.contains(&"stItem") && types.contains(&"ARRAY [0..2] OF stItem"));
    assert_eq!(project.structures[0].name, "stItem");
    let members = project.structures[0]
        .members
        .iter()
        .map(|member| &*member.name);
    assert_eq!(members.collect::<Vec<_>>().len(), 6);
}

#[test]
fn reads_devices_and_comments_of_labels() {
    let project = read(LABEL_FORMS).unwrap();
    assert!(project.problems.is_empty(), "{:?}", project.problems);
    let labels = &project.global_labels[0].labels;
    let label = |name: &str| labels.iter().find(|label| label.name == name).unwrap();
    // As GX Works2 writes them out in its own CSV.
    let input = label("gX");
    assert_eq!(
        (&*input.data_type, &*input.device, &*input.address),
        ("BOOL", "X10", "%IX16")
    );
    assert_eq!(
        (&*input.comment, &*input.remark),
        ("入力の割付", "備考の例")
    );
    assert_eq!(
        (&*label("gC").class, &*label("gC").initial),
        ("VAR_GLOBAL_CONSTANT", "12")
    );
    assert_eq!(label("gAuto").device, "");
    assert_eq!(label("gBit").device, "D520.3");
    assert_eq!(part(&project, "MAIN").labels.as_ref().unwrap().len(), 10);
}

fn words(content: &Content) -> Vec<String> {
    match content {
        Content::Instruction { name, operands } => [&[name.clone()], &operands[..]].concat(),
        Content::Statement { text } => vec!["文".into(), text.clone()],
        Content::Note { text } => vec!["ノート".into(), text.clone()],
        Content::Unknown {
            bytes, operands, ..
        } => [&[format!("?{bytes}")], &operands[..]].concat(),
    }
}

#[test]
fn reads_ladders_as_gx_works2_writes_them_out() {
    for (sample, expected) in LADDERS {
        let project = read(sample).unwrap();
        assert!(project.problems.is_empty(), "{:?}", project.problems);
        let main = part(&project, "MAIN");
        assert_eq!((main.language, &main.st), (Some(Language::Ladder), &None));
        let rows = main.ladder.as_ref().unwrap();
        assert_eq!(rows.len(), expected.lines().count());
        for (row, line) in rows.iter().zip(expected.lines()) {
            let (step, line) = line.split_once('\t').unwrap();
            assert_eq!(words(&row.content).join("\t"), line);
            // The CSV has no step for a note.
            if !matches!(row.content, Content::Note { .. }) {
                assert_eq!(row.step.unwrap().to_string(), step, "{line}");
            }
        }
    }
}

/// Reads parts of a ladder that are given without their lengths.
fn ladder(parts: &[&[u8]]) -> ladder::Ladder {
    let whole = parts.iter().flat_map(|part| {
        let size = part.len() as u8 + 2;
        [&[size], *part, &[size]].concat()
    });
    ladder::read(&whole.collect::<Vec<_>>(), 100)
}

fn lines(ladder: &ladder::Ladder) -> Vec<String> {
    let rows = ladder.rows.iter();
    rows.map(|row| words(&row.content).join(" ")).collect()
}

#[test]
fn constants_leave_out_only_zeros() {
    let read = |operand: &[u8]| {
        let ladder = ladder(&[&[0x4c, 2, 0], operand, &[0xa8, 0]]);
        assert!(ladder.problems.is_empty(), "{:?}", ladder.problems);
        lines(&ladder).remove(0)
    };
    assert_eq!(read(&[0xe8, 200]), "MOV K200 D0");
    assert_eq!(read(&[0xe8, 0xfa, 0xff]), "MOV K-6 D0");
    assert_eq!(read(&[0xe9, 0, 0, 0x80]), "MOV K8388608 D0");
    assert_eq!(read(&[0xe9, 0xff, 0xff, 0xff, 0xff]), "MOV K-1 D0");
    assert_eq!(read(&[0xea, 0xff, 0xff]), "MOV HFFFF D0");
    assert_eq!(read(&[0xee, 0x83, 0x5c]), "MOV \"ソ\" D0");
    // The same operands as the unread ones of the next test, in their known form.
    assert_eq!(read(&[0xed, 0, 0, 0x80, 0x3f]), "MOV E1.0+0 D0");
    assert_eq!(read(&[0x9f, 0]), "MOV FY0 D0");
}

#[test]
fn labels_have_no_steps() {
    let ladder = ladder(&[&[0], &[0x91, 0x90, 1], &[0x20], &[0xdf, b'r', b'u', b'n']]);
    assert!(ladder.problems.is_empty(), "{:?}", ladder.problems);
    assert_eq!(lines(&ladder), ["LD SM400", "OUT run"]);
    assert!(ladder.rows.iter().all(|row| row.step.is_none()));
}

#[test]
fn does_not_guess_what_it_does_not_know() {
    // An instruction, a device, and digits with a unit.
    let read = ladder(&[
        &[0],
        &[0x9c, 0],
        &[0x7e, 5, 1],
        &[0xa8, 1],
        &[0x20],
        &[0x99, 1],
        &[0x4c, 2, 0],
        &[0xf1, 1],
        &[0xf8, 3],
        &[0xab, 4],
        &[0xa8, 0],
    ]);
    assert_eq!(
        lines(&read),
        ["LD X0", "?7E0501 D1", "OUT ?9901", "MOV ?F101 F803 AB04 D0"]
    );
    let steps = read.rows.iter().map(|row| row.step).collect::<Vec<_>>();
    assert_eq!(steps, [Some(0), None, None, None]);
    assert_eq!(read.problems.len(), 2, "{:?}", read.problems);
    assert!(read
        .problems
        .iter()
        .any(|problem| problem.contains("命令か文: 1 件（最初は 107 ")));
    assert!(read
        .problems
        .iter()
        .any(|problem| problem.contains("引数: 2 件")));

    for parts in [
        // Too few and too many operands, none before an instruction, a lone prefix,
        // a bit past 15, a digit for a constant and a statement that is not text.
        &[&[0x4c, 2, 0][..], &[0xa8, 0]][..],
        &[&[0], &[0x9c, 0], &[0x9c, 1]],
        &[&[0x9c, 0]],
        &[&[0], &[0xf0, 1]],
        &[&[0], &[0xf2, 16], &[0xa8, 0]],
        &[&[0], &[0xf1, 1], &[0xe8, 1]],
        &[&[0], &[0xf0, 1], &[0xf0, 2], &[0xa8, 0]],
        &[
            &[0],
            &[0xf0, 1],
            &[0xf8, 0],
            &[0xf0, 2],
            &[0xf0, 3],
            &[0xab, 0],
        ],
        &[&[0], &[0xf0, 1], &[0xdf, b'n']],
        // A bit past F, and digits before a unit.
        &[&[0], &[0xf8, 3], &[0xf2, 16], &[0xab, 0]],
        &[&[0], &[0xf1, 4], &[0xf8, 3], &[0xab, 0]],
        // Real numbers in both ways of writing that are infinite, not a number, or of
        // another length.
        &[&[0x4c, 2, 0], &[0xec, 0, 0, 0x80, 0x7f], &[0xa8, 0]],
        &[&[0x4c, 2, 0], &[0xed, 0, 0, 0x80, 0x7f], &[0xa8, 0]],
        &[&[0x4c, 2, 0], &[0xed, 0, 0, 0xc0, 0x7f], &[0xa8, 0]],
        &[&[0x4c, 2, 0], &[0xed, 0, 0x80, 0x3f], &[0xa8, 0]],
        &[&[0x4c, 2, 0], &[0xed, 0, 0, 0, 0x80, 0x3f], &[0xa8, 0]],
        &[&[0], &[0xa8]],
        &[&[0], &[0xa8, 0, 0, 0, 0, 0]],
        &[&[0x80, 1, 0x83]],
        &[&[0x70, 8, 4, 3, b'A']],
        &[&[0x3c]],
    ] {
        assert!(!ladder(parts).problems.is_empty(), "{parts:?}");
    }
}

#[test]
fn reads_a_ladder_with_labels_and_a_block() {
    let project = read(LADDER_LABELS).unwrap();
    assert!(project.problems.is_empty(), "{:?}", project.problems);
    let rows = part(&project, "MAIN1LAD").ladder.as_ref().unwrap();
    assert!(rows.iter().all(|row| row.step.is_none()));
    let read = rows.iter().map(|row| words(&row.content).join("\t"));
    let expected = include_str!("expected/labels.txt").lines();
    assert_eq!(read.collect::<Vec<_>>(), expected.collect::<Vec<_>>());
}

#[test]
fn reads_a_ladder_up_to_where_it_breaks() {
    let whole = [3, 0, 3, 4, 0x9c, 0, 4, 3, 0x20, 3, 4, 0x9d, 1, 4];
    assert!(ladder::read(&whole, 0).problems.is_empty());
    for (at, value) in [(7, 0), (7, 1), (7, 9), (9, 4)] {
        let mut broken = whole;
        broken[at] = value;
        let ladder = ladder::read(&broken, 100);
        assert_eq!(lines(&ladder), ["LD X0"]);
        assert_eq!(ladder.problems, ["ラダーの 107 バイト目から先を読めません"]);
    }
}

#[test]
fn hides_a_block_with_a_password() {
    let mut made = Made::from(STRUCT_FB);
    *made.item("BlockPassword.bpw") = locks(&[("POU_01", 1), ("FbCount", 17)]);
    let project = made.read();
    nothing_shown(part(&project, "FbCount"), Hidden::BlockPassword);
    assert!(part(&project, "POU_01").st.is_some());
    // Neither the body nor the labels are anywhere in what is written out.
    let text = serde_json::to_string(&project).unwrap();
    assert!(
        !text.contains("oDone := oCnt >= 50") && !text.contains("bOld"),
        "{text}"
    );
}

#[test]
fn hides_a_ladder_with_a_password() {
    let mut made = Made::from(LADDERS[1].0);
    assert!(part(&made.read(), "MAIN").ladder.is_some());
    *made.item("BlockPassword.bpw") = locks(&[("MAIN", 17)]);
    let project = made.read();
    nothing_shown(part(&project, "MAIN"), Hidden::BlockPassword);
    assert!(!serde_json::to_string(&project)
        .unwrap()
        .contains("operands"));
}

#[test]
fn hides_what_the_passwords_do_not_tell_about() {
    let mut made = Made::from(STRUCT_FB);
    *made.item("BlockPassword.bpw") = locks(&[("POU_01", 1)]);
    nothing_shown(part(&made.read(), "FbCount"), Hidden::Unknown);

    // One byte less or more, and no part is known to be open.
    let whole = locks(&[("POU_01", 1), ("FbCount", 1)]);
    for bytes in [
        whole[..whole.len() - 1].to_vec(),
        [&whole[..], &[0]].concat(),
    ] {
        *made.item("BlockPassword.bpw") = bytes;
        let project = made.read();
        assert_eq!(project.problems[0].item, "BlockPassword.bpw");
        project
            .parts
            .iter()
            .for_each(|part| nothing_shown(part, Hidden::Unknown));
    }
    made.items.retain(|(name, _)| name != "BlockPassword.bpw");
    made.read()
        .parts
        .iter()
        .for_each(|part| nothing_shown(part, Hidden::Unknown));
}

#[test]
fn shows_nothing_of_a_project_with_users() {
    let mut made = Made::from(STRUCT_FB);
    // A value that is not known is taken as one with users.
    for value in ["true", "", "0"] {
        made.settings = managed(value);
        let project = made.read();
        assert!(project.user_management);
        project
            .parts
            .iter()
            .for_each(|part| nothing_shown(part, Hidden::UserManagement));
        assert!(project.global_labels.is_empty() && project.structures.is_empty());
    }
}

#[test]
fn does_not_choose_between_two_records_of_the_users() {
    let mut made = Made::from(STRUCT_FB);
    // Two projects, and one that does not tell: shown as one with users.
    for settings in [
        format!("{0}</D_Project><D_Project>{0}", managed("false")),
        "<iID>1</iID>".into(),
    ] {
        made.settings = settings;
        assert!(made.read().user_management);
    }
    for settings in [
        managed("true") + &managed("false"),
        managed("false") + &managed("false"),
        managed("false<x>true</x>"),
        format!("{0}<D_Project>{0}</D_Project>", managed("false")),
    ] {
        made.settings = settings;
        assert!(read(&made.bytes()).is_err(), "{}", made.settings);
    }
}

#[test]
fn tells_the_security_check_and_leaves_out_scrapped_items() {
    let mut made = Made::from(STRUCT_FB);
    made.security = vec![b'0'; 64];
    made.scrapped = "FbCount.Program.pou";
    let project = made.read();
    assert!(project.security_check);
    assert_eq!(
        project
            .parts
            .iter()
            .map(|part| &*part.name)
            .collect::<Vec<_>>(),
        ["POU_01"]
    );
}

#[test]
fn reads_the_rest_when_an_item_is_broken() {
    for name in [
        "FbCount.Program.pou",
        "FbCount.Labels.lh",
        "stItem.str",
        "Global1.gh",
    ] {
        let whole = Made::from(STRUCT_FB).item(name).clone();
        // Cut anywhere, or longer than it was: never read as if it were whole.
        for size in 0..=whole.len() {
            let mut made = Made::from(STRUCT_FB);
            let mut bytes = whole.clone();
            bytes.truncate(size);
            if size == whole.len() {
                bytes.push(0);
            }
            *made.item(name) = bytes;
            // Building the whole file again for each byte would take long.
            if size % 97 != 0 && size + 1 < whole.len() {
                continue;
            }
            let project = made.read();
            assert_eq!(project.problems.len(), 1, "{name} {size}");
            assert_eq!(project.problems[0].item, name);
            assert!(part(&project, "POU_01").st.is_some());
        }
    }
}

#[test]
fn a_huge_count_ends_at_the_end_of_the_item() {
    let mut made = Made::from(LABEL_FORMS);
    let item = made.item("Global1.gh");
    // The count follows the two names, each only an end mark, and the head.
    assert_eq!(item[54..58], 7_u32.to_le_bytes());
    set(item, 54, u32::MAX);
    assert_eq!(made.read().problems.len(), 1);
}

#[test]
fn refuses_broken_containers() {
    let whole = Made::from(STRUCT_FB).bytes();
    assert!(read(&whole).is_ok());
    assert!(read(b"PK").unwrap_err().contains(".gxw"));
    for size in (0..whole.len()).step_by(SECTOR) {
        assert!(read(&whole[..size]).is_err(), "{size}");
    }
    let table = whole.len() - SECTOR;
    for number in 0..(table - SECTOR) / SECTOR {
        // A sector that leads to itself, and one that leads out of the file.
        for next in [number as u32, 100_000] {
            let mut broken = whole.clone();
            set(&mut broken, table + number * 4, next);
            // A sector with the FAT itself is in no chain, the others are.
            assert!(read(&broken).is_err(), "{number} -> {next}");
        }
    }
    // The first directory entry after the root leads back to itself.
    let directory = u32::from_le_bytes(whole[48..52].try_into().unwrap()) as usize;
    let mut broken = whole.clone();
    set(&mut broken, (directory + 1) * SECTOR + 128 + 72, 1);
    assert!(read(&broken).unwrap_err().contains("輪"));
}

#[test]
fn any_changed_byte_is_read_or_refused_without_a_panic() {
    let whole = Made::from(STRUCT_FB).bytes();
    for at in (0..whole.len()).step_by(7) {
        let mut broken = whole.clone();
        broken[at] ^= 0xff;
        let _ = read(&broken);
    }
}
