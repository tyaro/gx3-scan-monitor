//! Steps for making the same settings by hand in GX Works3, compared with a saved project.
//! The steps come from the request that `write` takes, so both always ask for the same values.
use super::{CpuSettingsRequest, LatchRange, Stored, K, LATCHED, WRITABLE};
use crate::archive::Archive;
use crate::Result;
use serde::Serialize;
use std::path::Path;

/// Screen names were read from this version with this CPU.
const SCREEN_VERSION: &str = "1.130L";
const SCREEN_UNIT_ID: &str = super::WRITABLE_UNIT_ID;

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
    pub screen_names_from: &'static str,
    /// False when the screens of this CPU were never compared with the names used here.
    pub screen_names_checked_for_cpu: bool,
    pub steps: Vec<Step>,
    pub conversion: StepState,
}

pub fn guide(project: &Path, request: &CpuSettingsRequest) -> Result<Guide> {
    from_archive(&Archive::open(project)?, request)
}

pub(super) fn from_archive(archive: &Archive, request: &CpuSettingsRequest) -> Result<Guide> {
    let stored = Stored::load(archive)?;
    check_request(&stored, request)?;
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
                    ranges.iter().any(listed)
                        || (LATCHED.contains(symbol) && now.latch_ranges.iter().any(listed))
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
    if steps.is_empty() {
        return Err("設定する項目がありません".into());
    }

    // Only these settings leave a trace that tells whether the programs were converted.
    let traceable = request.memory_words.is_some() || !request.device_points.is_empty();
    let conversion = if archive.require_converted().is_err()
        || steps.iter().any(|step| step.state == StepState::ToSet)
    {
        StepState::ToSet
    } else if traceable && archive.has_memory_setting_id()? {
        StepState::Verified
    } else {
        StepState::CheckOnScreen
    };
    Ok(Guide {
        cpu: format!("{}CPU", archive.unit),
        project_sha256: archive.sha256().into(),
        screen_names_from: SCREEN_VERSION,
        screen_names_checked_for_cpu: archive.unit_id == SCREEN_UNIT_ID,
        steps,
        conversion,
    })
}

fn check_request(stored: &Stored, request: &CpuSettingsRequest) -> Result<()> {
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
    stored.plan(&writable).map(|_| ())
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
            "# CPUパラメータの設定手順\n\n- CPU: {}\n- 比べたGX3のSHA-256: `{}`\n- 画面の名前: GX Works3 {} とR08ENCPUで確かめたもの\n",
            self.cpu, self.project_sha256, self.screen_names_from
        );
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
        text += "\n「ラッチ範囲設定」は、デバイス設定の表で、そのデバイスのラッチの欄をダブルクリックすると開きます。\n";
        text += &format!(
            "\n## 3. 反映して全変換する\n\n1. 画面の右下の「適用」を押します。\n2. メニューの「変換」→「全変換」を選び、「OK」を押します。\n3. 出力の画面で、エラーが0件であることを確かめます。\n4. プロジェクトを保存します。\n\n全変換の状態: {}\n",
            match self.conversion {
                StepState::Verified => "照合済み",
                StepState::CheckOnScreen => "画面で確認（この設定だけでは、変換の有無をGX3から見分けられません）",
                _ => "まだ（または未確認）",
            }
        );
        text += "\n## 4. 確かめる\n\n保存したGX3で、もう一度この手順を出します。全変換の状態も含めて、すべて「照合済み」になれば、指定どおりです。「画面で確認」は、画面の値を見て確かめてください。\n";
        text
    }
}
