//! Steps for making the same settings by hand in GX Works3, compared with a saved project.
//! The steps come from the request that `write` takes, so both always ask for the same values.
use super::{
    check_latches, latch_key, CpuSettings, CpuSettingsRequest, EventTrigger, LatchRange, ProgramSetting,
    Stored, StoredProgram, K, LATCHED, WRITABLE,
};
use crate::archive::Archive;
use crate::project::parameters::{memory_setting_id, raw_trigger};
use crate::Result;
use serde::Serialize;
use std::path::Path;

/// The item for a trigger by a bit.
const BIT_ON: &str = "ビットデータのON(TRUE)";
/// Screen names were read from this version with these CPUs.
const SCREEN_VERSION: &str = "1.130L";
const SCREEN_UNIT_IDS: [&str; 2] = super::WRITABLE_UNIT_IDS;

/// (symbol, name on the device settings screen, numbered in hexadecimal, can be latched)
const DEVICES: [(&str, &str, bool, bool); 16] = [
    ("M", "内部リレー", false, true),
    ("B", "リンクリレー", true, true),
    ("SB", "リンク特殊リレー", true, false),
    ("F", "アナンシェータ", false, true),
    ("V", "エッジリレー", false, true),
    ("S", "ステップリレー", false, false),
    ("T", "タイマ", false, true),
    ("LT", "ロングタイマ", false, true),
    ("ST", "積算タイマ", false, true),
    ("LST", "ロング積算タイマ", false, true),
    ("C", "カウンタ", false, true),
    ("LC", "ロングカウンタ", false, true),
    ("D", "データレジスタ", false, true),
    ("W", "リンクレジスタ", true, true),
    ("SW", "リンク特殊レジスタ", true, false),
    ("L", "ラッチリレー", false, true),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    /// The project holds another value.
    ToSet,
    /// Written by this tool; GX Works3 has not saved the project since.
    Written,
    /// Read back from a project saved by GX Works3.
    Verified,
    /// Cannot be read from the project, so it stays open until someone looks.
    CheckOnScreen,
}

impl StepState {
    fn label(self) -> &'static str {
        match self {
            Self::ToSet => "要設定",
            Self::Written => "書込み済み（GX Works3での確認待ち）",
            Self::Verified => "照合済み",
            Self::CheckOnScreen => "画面で確認",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Step {
    pub screen: Vec<String>,
    pub item: String,
    pub value: String,
    pub current: Option<String>,
    pub state: StepState,
}

#[derive(Debug, Serialize)]
pub struct Guide {
    pub cpu: String,
    pub project_sha256: String,
    /// The project as it was before the settings were made.
    pub before_sha256: Option<String>,
    /// Whether the project holds the earlier settings plus this request and nothing else. Without
    /// the earlier project, or with a setting that cannot be read, nothing shows it.
    pub only_requested_changes: Option<bool>,
    pub screen_names_from: &'static str,
    /// False when the screens of this CPU were never compared with the names used here.
    pub screen_names_checked_for_cpu: bool,
    pub steps: Vec<Step>,
    pub conversion: StepState,
}

pub fn guide(project: &Path, before: Option<&Path>, request: &CpuSettingsRequest) -> Result<Guide> {
    let before = before.map(Archive::open).transpose()?;
    from_archive(&Archive::open(project)?, before.as_ref(), request)
}

pub(super) fn from_archive(
    archive: &Archive,
    before: Option<&Archive>,
    request: &CpuSettingsRequest,
) -> Result<Guide> {
    let stored = Stored::load(archive)?;
    let mut target = match before {
        Some(before) if before.unit_id != archive.unit_id => {
            return Err("設定前のGX3とCPUの形名が違います".into());
        }
        Some(before) => target(Stored::load(before)?, request)?,
        None => target(Stored::load(archive)?, request)?,
    };
    let saved = !archive.is_marked();
    let compare = |same: bool| match (same, saved) {
        (false, _) => StepState::ToSet,
        (true, false) => StepState::Written,
        (true, true) => StepState::Verified,
    };
    let now = &stored.settings;
    let mut steps = Vec::new();
    let mut add = |screen: &[&str], item: String, value: String, current: Option<String>| {
        let state = match &current {
            Some(current) => compare(*current == value),
            None => StepState::CheckOnScreen,
        };
        let screen = screen.iter().map(|name| (*name).to_owned()).collect();
        steps.push(Step { screen, item, value, current, state });
    };

    let memory_page = "デバイス/ラベルメモリエリア設定";
    if let Some(memory) = request.memory_words {
        let screen = ["メモリ/デバイス設定", memory_page, "デバイス/ラベルメモリエリア容量設定"];
        let old = now.memory_words;
        for (item, new, old) in [
            ("デバイスエリア容量", memory.device, old.device),
            ("ラベルエリア容量", memory.label, old.label),
            ("ラッチラベルエリア容量", memory.latch_label, old.latch_label),
            ("ファイル格納エリア容量", memory.file_storage, old.file_storage),
        ] {
            add(&screen, item.into(), k_words(new), Some(k_words(old)));
        }
    }
    if let Some(register) = &request.file_register {
        let screen = ["ファイル設定", "ファイルレジスタ設定"];
        let old = now.file_register.as_ref();
        let shared = "全プログラムで共通のファイルレジスタを使用する";
        let usage = if old.is_some() { shared } else { "使用しない" };
        add(&screen, "使用有無設定".into(), shared.into(), Some(usage.into()));
        let words = old.map_or("設定なし".into(), |old| k_words(old.words));
        add(&screen, "容量".into(), k_words(register.words), Some(words));
        let name = old.map_or("設定なし".into(), |old| old.file_name.clone());
        add(&screen, "ファイル名".into(), register.file_name.clone(), Some(name));
    }
    let detail =
        ["メモリ/デバイス設定", memory_page, "デバイス/ラベルメモリエリア詳細設定", "デバイス設定 <詳細設定>"];
    for (symbol, name, ..) in DEVICES {
        if let Some(points) = request.device_points.get(symbol) {
            let current = now.device_points.get(symbol).map(|points| k_points(*points));
            add(&detail, format!("{name}（{symbol}）の点数"), k_points(*points), current);
        }
    }
    if let Some(ranges) = &request.latch_ranges {
        for latch in [1, 2] {
            let devices: Vec<_> = DEVICES
                .iter()
                .filter(|(symbol, ..)| {
                    // Every readable range is replaced, so a leftover one has to go as well.
                    let listed = |range: &LatchRange| range.device == *symbol && range.latch == latch;
                    let replaced = LATCHED.contains(symbol)
                        || ranges.iter().any(|range| range.device == *symbol);
                    ranges.iter().any(listed) || (replaced && now.latch_ranges.iter().any(listed))
                })
                .collect();
            for (symbol, name, hex, _) in devices {
                let show = |ranges: &[LatchRange]| latch_text(ranges, symbol, latch, *hex);
                let readable = WRITABLE.iter().any(|(device, ..)| device == symbol);
                let screen = [&detail[..], &["ラッチ範囲設定", if latch == 1 { "ラッチ(1)" } else { "ラッチ(2)" }]]
                    .concat();
                let current = readable.then(|| show(&now.latch_ranges));
                add(&screen, format!("{name}（{symbol}）の先頭 ～ 最終"), show(ranges), current);
            }
        }
    }
    let page = ["プログラム設定", "プログラム設定", "プログラム設定 <詳細設定>"];
    let information = |name: &str| format!("{name} の「詳細設定情報」");
    let asked = |name: &String| match &target.programs[name] {
        StoredProgram::Triggered(setting) => Ok(setting),
        _ => Err(format!("{name}: programs の設定を読み取れません")),
    };
    for name in request.programs.keys() {
        let kind = if asked(name)?.fixed_scan() { "定周期" } else { "イベント" };
        let own = now.programs.get(name).map_or("プログラムがありません", execution_type);
        add(&page, format!("{name} の「実行タイプ」の「種別」"), kind.into(), Some(own.into()));
    }
    for name in request.programs.keys() {
        let setting = asked(name)?;
        let dialog = if setting.fixed_scan() { "定周期実行タイプ詳細設定" } else { "イベント実行タイプ詳細設定" };
        let row = information(name);
        let old = match now.programs.get(name) {
            Some(StoredProgram::Triggered(own)) => Some(trigger_rows(own)),
            Some(StoredProgram::Unreadable { .. }) => None,
            _ => Some(vec![]),
        };
        for (item, value) in trigger_rows(setting) {
            let current = old.as_ref().map(|old| {
                let own = old.iter().find(|own| own.0 == item);
                own.map_or("設定なし".into(), |own| own.1.clone())
            });
            add(&[page[0], page[1], page[2], &row, dialog], item.into(), value, current);
        }
    }
    if let Some(register) = &request.file_register {
        // GX Works3 keeps this range in step with the file register, and so does `write`.
        let show = |settings: &CpuSettings| latch_text(&settings.latch_ranges, "ZR", 2, false);
        let screen = [&detail[..], &["ラッチ範囲設定", "ラッチ(2)"]].concat();
        let (wanted, current) = (show(&target), show(now));
        add(&screen, "ファイルレジスタ（ZR）の先頭 ～ 最終".into(), wanted.clone(), Some(current));
        // Without the earlier project, a partial range may be intended or left over.
        if before.is_none() && wanted != format!("0 ～ {}", register.words - 1) {
            if let Some(step) = steps.last_mut() {
                step.state = StepState::CheckOnScreen;
            }
        }
    }
    for name in request.programs.keys() {
        // The value may be there without the device: only the screen shows that.
        if stored.unknown_points(asked(name)?, now)?.is_some() {
            let row = information(name);
            let held = |step: &&mut Step| {
                step.screen.contains(&row) && step.item == BIT_ON && step.state != StepState::ToSet
            };
            for step in steps.iter_mut().filter(held) {
                step.state = StepState::CheckOnScreen;
            }
        }
    }
    if steps.is_empty() {
        return Err("設定する項目がありません".into());
    }

    // What cannot be read cannot be compared: another difference shows, but not that there is none.
    let mut unreadable = false;
    for (name, own) in &now.programs {
        if !matches!(own, StoredProgram::Unreadable { .. }) {
            continue;
        }
        if request.programs.contains_key(name) {
            target.programs.insert(name.clone(), own.clone());
            unreadable = true;
        } else if let Some(before) = before.filter(|_| target.programs.get(name) == Some(own)) {
            // The same reason does not mean the same setting.
            unreadable |= raw_trigger(before, name)? != raw_trigger(archive, name)?;
        }
    }
    let only_requested_changes = before.and_then(|_| {
        let mut now = now.clone();
        now.latch_ranges.sort_by_key(latch_key);
        let same = now == target;
        (!same || !unreadable).then_some(same)
    });
    // 3409h follows the device points and the memory split. Only a value that differs from
    // the earlier project and is in the programs shows that they were converted since.
    let id = |archive: &Archive| memory_setting_id(&archive.read("CPU.PRM")?);
    let converted_since = match before {
        Some(before) => {
            let (old, new) = (id(before)?, id(archive)?);
            old.is_some() && new.is_some() && old != new
        }
        None => false,
    };
    let conversion = if archive.require_converted().is_err()
        || steps.iter().any(|step| step.state == StepState::ToSet)
    {
        StepState::ToSet
    } else if converted_since
        && only_requested_changes == Some(true)
        && steps.iter().all(|step| step.state != StepState::CheckOnScreen)
    {
        StepState::Verified
    } else {
        StepState::CheckOnScreen
    };
    Ok(Guide {
        cpu: format!("{}CPU", archive.unit),
        project_sha256: archive.sha256().into(),
        before_sha256: before.map(|before| before.sha256().into()),
        only_requested_changes,
        screen_names_from: SCREEN_VERSION,
        screen_names_checked_for_cpu: SCREEN_UNIT_IDS.contains(&archive.unit_id.as_str()),
        steps,
        conversion,
    })
}

/// The settings that `stored` should hold once the request is made, as far as they can be read.
pub(super) fn target(mut stored: Stored, request: &CpuSettingsRequest) -> Result<CpuSettings> {
    let ranges = request.latch_ranges.as_deref().unwrap_or_default();
    for name in request.device_points.keys() {
        if !DEVICES.iter().any(|(symbol, ..)| symbol == name) {
            return Err(format!("デバイス {name} の点数は設定できません"));
        }
    }
    for range in ranges {
        if !DEVICES.iter().any(|(symbol, _, _, latched)| *latched && *symbol == range.device) {
            return Err(format!("デバイス {} のラッチ範囲は設定できません", range.device));
        }
        if range.device == "L" && range.latch == 1 {
            return Err("ラッチリレー（L）に設定できるのはラッチ(2)だけです".into());
        }
        if range.points == 0
            || !matches!(range.latch, 1 | 2)
            || range.start.checked_add(range.points).is_none()
        {
            return Err("ラッチ範囲は1点以上、ラッチの種類は1か2で指定してください".into());
        }
    }
    // The part that can be written is checked the same way as when it is written.
    let writable = CpuSettingsRequest {
        programs: request.programs.clone(),
        device_points: request
            .device_points
            .iter()
            .filter(|(name, _)| WRITABLE.iter().any(|(device, ..)| device == name))
            .map(|(name, points)| (name.clone(), *points))
            .collect(),
        memory_words: request.memory_words,
        file_register: request.file_register.clone(),
        latch_ranges: request.latch_ranges.as_ref().map(|ranges| {
            ranges.iter().filter(|range| LATCHED.contains(&range.device.as_str())).cloned().collect()
        }),
    };
    let by_hand: Vec<_> =
        ranges.iter().filter(|range| !LATCHED.contains(&range.device.as_str())).cloned().collect();
    // Ranges about to be replaced must not be checked against the new points.
    stored
        .settings
        .latch_ranges
        .retain(|old| !by_hand.iter().any(|range| range.device == old.device));
    let mut target = stored.plan(&writable)?;
    target.latch_ranges.extend(by_hand);
    // Points that cannot be read back still bound the latch ranges asked for with them.
    let mut limits = target.clone();
    limits.device_points.extend(request.device_points.clone());
    check_latches(&limits)?;
    let readable = |range: &LatchRange| {
        range.device == "ZR"
            || range.device.starts_with("0x")
            || WRITABLE.iter().any(|(device, ..)| *device == range.device)
    };
    target.latch_ranges.retain(readable);
    target.latch_ranges.sort_by_key(latch_key);
    Ok(target)
}

fn execution_type(program: &StoredProgram) -> &'static str {
    match program {
        StoredProgram::Standby => "待機",
        StoredProgram::Scan => "スキャン",
        StoredProgram::Initial => "初期",
        StoredProgram::Triggered(own) if own.fixed_scan() => "定周期",
        StoredProgram::Triggered(_) => "イベント",
        StoredProgram::Unreadable { execution_type, .. } => match *execution_type {
            "fixed_scan" => "定周期",
            "event" => "イベント",
            _ => "読み取れません",
        },
    }
}

/// The rows of the dialog of a program: the name of the item and its value.
fn trigger_rows(setting: &ProgramSetting) -> Vec<(&'static str, String)> {
    let time = |text: &str| match text.strip_suffix("ms") {
        Some(number) => format!("{number}（単位 ms）"),
        None => format!("{}（単位 s）", text.trim_end_matches('s')),
    };
    let (kind, value) = match setting {
        ProgramSetting::FixedScan(text) => return vec![("定周期間隔", time(text))],
        ProgramSetting::Event(EventTrigger::BitOn(text)) => (BIT_ON, text.clone()),
        ProgramSetting::Event(EventTrigger::Elapsed(text)) => ("時間経過", time(text)),
        ProgramSetting::Event(EventTrigger::Interrupt(text)) => ("割込み発生", text.clone()),
    };
    vec![("トリガ種別", kind.into()), (kind, value), ("出力及びタイマの現在値をクリア", "クリアしない".into())]
}

fn k_words(words: u32) -> String {
    format!("{} Kワード", words / K)
}

fn k_points(points: u32) -> String {
    if points != 0 && points.is_multiple_of(K) {
        format!("{}K", points / K)
    } else {
        points.to_string()
    }
}

fn latch_text(ranges: &[LatchRange], device: &str, latch: u8, hex: bool) -> String {
    let number = |value: u32| if hex { format!("{value:X}") } else { value.to_string() };
    let mut found: Vec<_> =
        ranges.iter().filter(|range| range.device == device && range.latch == latch).collect();
    found.sort_by_key(|range| range.start);
    if found.is_empty() {
        return "設定なし".into();
    }
    let texts: Vec<_> = found
        .iter()
        .map(|range| format!("{} ～ {}", number(range.start), number(range.start + range.points - 1)))
        .collect();
    texts.join("、")
}

impl Guide {
    pub fn markdown(&self) -> String {
        let mut text = format!(
            "# CPUパラメータの設定手順\n\n- CPU: {}\n- 比べたGX3のSHA-256: `{}`\n- 画面の名前: GX Works3 {} とR04CPU・R08ENCPUで確かめたもの\n",
            self.cpu, self.project_sha256, self.screen_names_from
        );
        if let Some(before) = &self.before_sha256 {
            text += &format!("- 設定前のGX3のSHA-256: `{before}`\n");
        }
        if self.only_requested_changes == Some(false) {
            text += "- **読み取れる設定が、設定前のGX3に指定を足した結果と違います。** 設定が済んでいないか、指定に無い設定も変わっています\n";
        }
        if self.before_sha256.is_some() && self.only_requested_changes.is_none() {
            text += "- **読み取れない設定があるので、指定どおりかを確かめられません。** 「画面で確認」の項目を見てください\n";
        }
        if !self.screen_names_checked_for_cpu {
            text += "- **このCPUの画面では確かめていません。** 項目の名前や位置が違うことがあります\n";
        }
        text += &format!(
            "\n## 1. 画面を開く\n\nナビゲーションの「パラメータ」→「{}」→「CPUパラメータ」をダブルクリックします。\n\n## 2. 値を設定する\n",
            self.cpu
        );
        let mut screen: &[String] = &[];
        for step in &self.steps {
            if step.screen != screen {
                screen = &step.screen;
                text += &format!(
                    "\n### {}\n\n| 項目 | 設定する値 | 今の値 | 状態 |\n|---|---|---|---|\n",
                    screen.join(" → ")
                );
            }
            let current = step.current.as_deref().unwrap_or("読み取れません");
            let cells = [step.item.as_str(), &step.value, current, step.state.label()];
            text += &format!("| {} |\n", cells.map(|cell| cell.replace('|', "\\|")).join(" | "));
        }
        let opened = |name: &str| self.steps.iter().any(|step| step.screen.iter().any(|own| own.contains(name)));
        if opened("詳細設定情報") {
            text += "\n「プログラム設定」の右の「<詳細設定>」をダブルクリックすると、プログラムの表が出ます。先に「種別」を合わせます。「詳細設定情報」の欄を選び、右端のボタンを押すと、そのプログラムの詳細設定が開きます。値を入れて「OK」を押します。イベントの「出力及びタイマの現在値をクリア」は、選んだトリガ種別の下の行です。プログラム設定の画面は、R08ENCPUだけで確かめています。\n";
        }
        if opened("ラッチ範囲設定") {
            text += "\n「ラッチ範囲設定」は、デバイス設定の表で、そのデバイスのラッチの欄をダブルクリックすると開きます。ラッチ(1)・ラッチ(2)のタブを選び、空いている行でデバイスを選んで先頭と最終を入れ、「OK」を押します。ファイルレジスタ（ZR）の行は、ファイルレジスタを設定すると自動で入ります。値が違うときだけ直します。\n";
        }
        text += &format!(
            "\n## 3. 反映して全変換する\n\n1. 「チェック」を押し、結果を確かめます。この道具は、GX3から読み取れないデバイスの点数や上限を検査していません。\n2. 画面の右下の「適用」を押します。\n3. メニューの「変換」→「全変換」を選び、「OK」を押します。\n4. 出力の画面で、エラーが0件であることを確かめます。\n5. プロジェクトを保存します。\n\n全変換の状態: {}\n",
            match self.conversion {
                StepState::Verified => "照合済み",
                StepState::CheckOnScreen => "画面で確認（全変換したことは、このGX3からは確かめられません）",
                _ => "まだ（または未確認）",
            }
        );
        text += "\n## 4. 確かめる\n\n保存したGX3で、もう一度この手順を別の名前で出します。`--before` に設定前のGX3を渡すと、デバイス点数かメモリの配分が変わったときは、全変換したことも確かめます。全変換の状態も含めて、すべて「照合済み」になれば、指定どおりです。「画面で確認」は、画面の値を見て確かめてください。\n";
        text
    }
}
