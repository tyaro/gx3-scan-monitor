mod block_sheet;
mod cause_table;
mod comment_check;
mod external_if;
mod gxw_view;
mod index_range;
mod instruction_support;
mod monitor;
mod multi;
mod project_input;
mod scenario_draft;
mod plcopen_compare;
mod slmp;
mod st_fb_transfer;
mod unit_compare;
#[cfg(gx3sim_private_regressions)]
#[path = "../../../private-regressions/gx3sim/warm_start.rs"]
mod private_warm_start;

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "使い方: gx3sim <IR_FILE|標準GX3|PLCopen XML> [--inspect | --instruction-status | [--end-digests] [--scan-timing | --scan-profile]]
実効番地の試走記録: gx3sim <IR_FILE|標準GX3> --trace-addresses [--scans N] [--set Z0=値] [--set-at 秒:Z0=値]
監視: gx3sim --monitor <標準GX3|PLCopen XML> [--help]
多局監視: gx3sim --monitor --multi 局1.gx3 局2.gx3 [--help]
通信: --slmp [HOST:]PORT [--scans N] [--slmp-fast] [--end-digests]
複数PLC: gx3sim --multi 設定.json [--until-ms N] [--fast] [--parallel] [--end-digests] [--link-trace] [--scan-timing] [--station-outage 局:開始ms:復帰ms] [--station-restart 局:停電ms:復電ms] [--commands] [--watch-end 局:番地]
  --parallel は外部SLMP接続のない試走で同時刻の局を並列計算
CC-Link IE Control自動復元: gx3sim --multi 局1.gx3 [局1の試走設定] 局2.gx3 [局2の試走設定] [--links-only] [--cycle-ms N]
ライブラリ: gx3sim --library-instruction <MlibDB.db|SlibDB.db> <命令名>
計装タグ割付照合: gx3sim --check-tag-fadb <標準GX3> <展開したTAGMAP.csv> [--scada-read]
命令の対応表: gx3sim --instruction-support <MlibDB.db> [<SlibDB.db>] [--cpu CPU番号 [--json <新しい出力.json>]]
設備IF照合: gx3sim --check-external-if <標準GX3> <定義.json> [<圧縮GX3>]
出力の原因の表: gx3sim --cause-table <標準GX3> [--tree-from <圧縮GX3>] [--json <出力.json>] <出力>...
1号と2号の回路の比較: gx3sim --compare-units <標準GX3> [--tree-from <圧縮GX3>] [--settings <設定.json>] [--json <出力.json>]
デバイスコメントと回路の照合: gx3sim --check-comments <標準GX3> [--tree-from <圧縮GX3>] [--json <出力.json>]
配列の範囲を出る添字: gx3sim --check-index-range <標準GX3> [--tree-from <圧縮GX3>] [--json <出力.json>]
GX Works2 のプロジェクトを読む: gx3sim --read-gxw <GXW> [--part <部品>] [--json <出力.json>]
試験台本の下書き: gx3sim --scenario-draft <標準GX3> [--tree-from <圧縮GX3>] --classification <分類.json> [--json <台本.json>]
PLCopen XML予約名検査: gx3sim --check-plcopen-names <PLCopen XML>
ST図面試作: gx3sim --generate-st-diagrams <ST本文> <試走XML> <LD出力オフセット> <FBD出力オフセット>
PLCopen XML本文生成: gx3sim --write-plcopen-bodies <PLCopen XML> <標準GX3> <圧縮GX3> <出力GX3>
CPU設定の表示: gx3sim --show-cpu-settings <標準GX3>
CPU設定の書込み: gx3sim --write-cpu-settings <設定JSON> <標準GX3> <出力GX3>
CPU設定を画面で行う手順: gx3sim --cpu-settings-guide <設定JSON> <標準GX3> [出力Markdown] [--before <設定前の標準GX3>]
PLCopen XML骨組み生成: gx3sim --build-plcopen-skeleton <PLCopen XML> <標準テンプレート> <圧縮テンプレート> <標準書式見本> <圧縮書式見本> <出力GX3>
PLCopen XMLから本文入りのGX3: gx3sim --build-plcopen-project <PLCopen XML> <標準テンプレート> <圧縮テンプレート> <標準書式見本> <圧縮書式見本> <出力GX3>
PLCopen XML照合: gx3sim --compare-plcopen <PLCopen XML> <全変換済み標準GX3> <対応する圧縮GX3> <試験定義.json> [結果.json]
試験定義にSHA-256を入れる: gx3sim --set-compare-hashes <PLCopen XML> <全変換済み標準GX3> <対応する圧縮GX3> <試験定義.json>
PLCopen XMLからGX3を作る手順: gx3sim --plcopen-guide <PLCopen XML> <作業フォルダー> <R04CPU|R08ENCPU> [出力Markdown]
標準GX3: --export-ir <出力.json[.gz]> / --list-members / --mil-member <メンバー> / --dm-member <保存メモリ> / --gx3-order / --tree-from <対応する圧縮GX3> / --scans N / --scan-ms MS / --set D0=値 / --set-file <入力.txt> / --set-at 秒:X0=1 / --operation-error skip-zero|stop|skip / --initial zero|dm|dm+labels|latch|latch+labels
PLCopen XMLの定周期・イベント: --cpu-settings <設定JSON>（programs に周期・起動の条件）";

fn run() -> Result<(), String> {
    let mut path = None;
    let mut show_digests = false;
    let mut measure_scans = false;
    let mut profile_scans = false;
    let mut trace_addresses = false;
    let mut inspect = false;
    let mut instruction_status = false;
    let mut export_ir = None;
    let mut list_members = false;
    let mut mil_member = None;
    let mut gx3_order = false;
    let mut options = gx3sim_reader::Options::default();
    #[cfg(gx3sim_private_regressions)]
    let mut private_warm_start = false;
    let mut has_options = false;
    let mut slmp_endpoint = None;
    let mut slmp_fast = false;
    let mut scan_override = None;
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "--st-fb") {
        args.next();
        return st_fb_transfer::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--check-external-if") {
        args.next();
        return external_if::run(&args.map(PathBuf::from).collect::<Vec<_>>());
    }
    if args.peek().is_some_and(|arg| arg == "--cause-table") {
        args.next();
        return cause_table::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--compare-units") {
        args.next();
        return unit_compare::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--check-comments") {
        args.next();
        return comment_check::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--check-index-range") {
        args.next();
        return index_range::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--read-gxw") {
        args.next();
        return gxw_view::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--block-sheets") {
        args.next();
        return block_sheet::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--scenario-draft") {
        args.next();
        return scenario_draft::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--compare-plcopen") {
        args.next();
        return plcopen_compare::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--set-compare-hashes") {
        args.next();
        return plcopen_compare::set_hashes(args);
    }
    if args.peek().is_some_and(|arg| arg == "--plcopen-guide") {
        args.next();
        let paths = args.map(PathBuf::from).collect::<Vec<_>>();
        let (source, folder, cpu, output) = match paths.as_slice() {
            [source, folder, cpu] => (source, folder, cpu, None),
            [source, folder, cpu, output] => (source, folder, cpu, Some(output)),
            _ => return Err(USAGE.into()),
        };
        let guide = gx3sim_reader::plcopen::guide::guide(source, folder, cpu.to_str().ok_or(USAGE)?)?;
        if let Some(output) = output {
            // The same guide is made again after every step, so an earlier one gives way.
            let title = gx3sim_reader::plcopen::guide::TITLE.as_bytes();
            save_over(output, guide.markdown(output).as_bytes(), |old| old.starts_with(title))?;
        }
        println!("{}", serde_json::to_string_pretty(&guide).map_err(|err| err.to_string())?);
        return Ok(());
    }
    if args.peek().is_some_and(|arg| arg == "--check-plcopen-names") {
        args.next();
        let source = PathBuf::from(args.next().ok_or(USAGE)?);
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        gx3sim_reader::plcopen::check_gx3_names(&source)?;
        println!("事前検査の対象となる予約名との衝突はありません。");
        return Ok(());
    }
    if args.peek().is_some_and(|arg| arg == "--generate-st-diagrams") {
        use std::io::Read;
        args.next();
        let paths = args.map(PathBuf::from).collect::<Vec<_>>();
        let [source, output, ld, fbd] = paths.as_slice() else {
            return Err(USAGE.into());
        };
        let offset = |arg: &PathBuf| arg.to_str()
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or("出力オフセットには非負整数を指定してください");
        let mut text = String::new();
        std::fs::File::open(source).map_err(|err| format!("STを開けません: {err}"))?
            .take(128 * 1024 + 1).read_to_string(&mut text)
            .map_err(|err| format!("STを読み取れません: {err}"))?;
        if text.len() > 128 * 1024 {
            return Err("STは128 KiBまでです".into());
        }
        let xml = gx3sim_reader::plcopen::generate_st_diagrams(&text, offset(ld)?, offset(fbd)?)?;
        return save_plcopen(output, xml.as_bytes(), &serde_json::json!({"state":"xml_generated"}));
    }
    if args.peek().is_some_and(|arg| arg == "--write-plcopen-bodies") {
        args.next();
        let source = PathBuf::from(args.next().ok_or(USAGE)?);
        let standard = PathBuf::from(args.next().ok_or(USAGE)?);
        let compressed = PathBuf::from(args.next().ok_or(USAGE)?);
        let output = PathBuf::from(args.next().ok_or(USAGE)?);
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let (bytes, report) =
            gx3sim_reader::plcopen::write_standard(&source, &standard, &compressed)?;
        return save_plcopen(&output, &bytes, &report);
    }
    if args.peek().is_some_and(|arg| arg == "--show-cpu-settings") {
        args.next();
        let paths = args.map(PathBuf::from).collect::<Vec<_>>();
        let [project] = paths.as_slice() else {
            return Err(USAGE.into());
        };
        let settings = gx3sim_reader::cpu_settings::read(project)?;
        println!("{}", serde_json::to_string_pretty(&settings).map_err(|err| err.to_string())?);
        return Ok(());
    }
    if args.peek().is_some_and(|arg| arg == "--cpu-settings-guide") {
        args.next();
        let (mut paths, mut before) = (Vec::new(), None);
        while let Some(arg) = args.next() {
            if arg == "--before" && before.is_none() {
                before = Some(PathBuf::from(args.next().ok_or(USAGE)?));
            } else {
                paths.push(PathBuf::from(arg));
            }
        }
        let (request, project, output) = match paths.as_slice() {
            [request, project] => (request, project, None),
            [request, project, output] => (request, project, Some(output)),
            _ => return Err(USAGE.into()),
        };
        let guide = gx3sim_reader::cpu_settings::guide::guide(
            project,
            before.as_deref(),
            &project_input::read_cpu_settings(request)?,
        )?;
        if let Some(output) = output {
            return save_plcopen(output, guide.markdown().as_bytes(), &guide);
        }
        println!("{}", serde_json::to_string_pretty(&guide).map_err(|err| err.to_string())?);
        return Ok(());
    }
    if args.peek().is_some_and(|arg| arg == "--write-cpu-settings") {
        args.next();
        let paths = args.map(PathBuf::from).collect::<Vec<_>>();
        let [request, project, output] = paths.as_slice() else {
            return Err(USAGE.into());
        };
        let request = project_input::read_cpu_settings(request)?;
        let (bytes, report) = gx3sim_reader::cpu_settings::write(project, &request)
            .map_err(|err| format!("{err}\n画面で設定する手順は --cpu-settings-guide で出せます"))?;
        return save_plcopen(output, &bytes, &report);
    }
    if let Some(command) = args.next_if(|arg| arg == "--build-plcopen-skeleton" || arg == "--build-plcopen-project") {
        let paths = args.map(PathBuf::from).collect::<Vec<_>>();
        let [source, standard, compressed, format_standard, format_compressed, output] =
            paths.as_slice()
        else {
            return Err(USAGE.into());
        };
        let (bytes, report) = if command == "--build-plcopen-project" {
            gx3sim_reader::plcopen::build_project
        } else {
            gx3sim_reader::plcopen::build_skeleton
        }(source, standard, compressed, format_standard, format_compressed)?;
        return save_plcopen(output, &bytes, &report);
    }
    if args.peek().is_some_and(|arg| arg == "--monitor") {
        args.next();
        return monitor::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--check-tag-fadb") {
        args.next();
        let project = PathBuf::from(args.next().ok_or(USAGE)?);
        let tagmap = PathBuf::from(args.next().ok_or(USAGE)?);
        let scada_read = match args.next() {
            None => false,
            Some(arg) if arg == "--scada-read" && args.next().is_none() => true,
            Some(_) => return Err(USAGE.into()),
        };
        let mut report = gx3sim_reader::tag_fbs::fadb::check(&project, &tagmap)?;
        let ready = !scada_read || report.select_scada_read();
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
        if !report.compatible {
            return Err("GX3とFADBの計装タグ割付が一致しません。".into());
        }
        return if ready {
            Ok(())
        } else {
            Err("SCADA読取り用の計装タグ割付を確定できません。".into())
        };
    }
    if args.peek().is_some_and(|arg| arg == "--multi") {
        args.next();
        return multi::run(args);
    }
    if args.peek().is_some_and(|arg| arg == "--instruction-support") {
        args.next();
        return instruction_support::run(args);
    }
    if args
        .peek()
        .is_some_and(|arg| arg == "--library-instruction")
    {
        args.next();
        let catalog = PathBuf::from(args.next().ok_or(USAGE)?);
        let name = project_input::argument("--library-instruction", &mut args)?;
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let document = gx3sim_reader::library_catalog::inspect(&catalog, &name)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    while let Some(argument) = args.next() {
        if argument == "--help" || argument == "-h" {
            println!("{USAGE}");
            return Ok(());
        }
        if argument == "--export-ir" {
            if export_ir.is_some() {
                return Err(USAGE.to_owned());
            }
            export_ir = Some(PathBuf::from(
                args.next().ok_or("--export-ir の出力先がありません")?,
            ));
        } else if argument == "--test3-warm" {
            #[cfg(gx3sim_private_regressions)]
            {
                private_warm_start = true;
                has_options = true;
            }
            #[cfg(not(gx3sim_private_regressions))]
            return Err(USAGE.to_owned());
        } else if argument == "--gx3-order" {
            gx3_order = true;
        } else if argument == "--tree-from" {
            if options.tree_from.is_some() {
                return Err(USAGE.to_owned());
            }
            options.tree_from = Some(PathBuf::from(
                args.next().ok_or("--tree-from の圧縮GX3がありません")?,
            ));
        } else if argument == "--mil-member" {
            if mil_member.is_some() {
                return Err(USAGE.to_owned());
            }
            mil_member = Some(project_input::argument("--mil-member", &mut args)?);
        } else if argument == "--list-members" {
            list_members = true;
        } else if argument == "--slmp" {
            if slmp_endpoint.is_some() {
                return Err(USAGE.to_owned());
            }
            slmp_endpoint = Some(project_input::argument("--slmp", &mut args)?);
        } else if argument == "--slmp-fast" {
            slmp_fast = true;
        } else if argument == "--scans" {
            let value = project_input::argument("--scans", &mut args)?;
            project_input::setting(&mut options, "--scans", &value)?;
            scan_override = Some(options.scans);
        } else if matches!(
            argument.to_str(),
            Some(
                "--scan-ms"
                    | "--operation-error"
                    | "--set"
                    | "--set-file"
                    | "--set-at"
                    | "--initial"
                    | "--cpu-settings"
                    | "--dm-member"
            )
        ) {
            let flag = argument.to_str().unwrap();
            let value = project_input::argument(flag, &mut args)?;
            project_input::setting(&mut options, flag, &value)?;
            has_options = true;
        } else if argument == "--end-digests" {
            show_digests = true;
        } else if argument == "--scan-timing" {
            measure_scans = true;
        } else if argument == "--scan-profile" {
            profile_scans = true;
        } else if argument == "--trace-addresses" {
            trace_addresses = true;
        } else if argument == "--inspect" {
            inspect = true;
        } else if argument == "--instruction-status" {
            instruction_status = true;
        } else if path.is_none() && !argument.to_string_lossy().starts_with('-') {
            path = Some(PathBuf::from(argument));
        } else {
            return Err(USAGE.to_owned());
        }
    }
    let path = path.ok_or_else(|| USAGE.to_owned())?;
    if (measure_scans && profile_scans)
        || ((inspect || instruction_status)
            && (show_digests || measure_scans || profile_scans || (inspect && instruction_status)))
    {
        return Err(USAGE.to_owned());
    }
    let gx3 = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gx3"));
    let xml = project_input::is_plcopen(&path);
    let diagnostics = [list_members, gx3_order, mil_member.is_some()]
        .into_iter()
        .filter(|enabled| *enabled)
        .count();
    if xml && (diagnostics > 0 || instruction_status) {
        return Err("GX3のメンバー・MILの診断には標準GX3を指定してください".into());
    }
    if !(gx3 || xml)
        && (diagnostics > 0
            || has_options
            || export_ir.is_some()
            || options.tree_from.is_some()
            || scan_override.is_some() && slmp_endpoint.is_none())
    {
        return Err("指定した設定は標準GX3の入力で使用してください".into());
    }
    let standalone = diagnostics > 0 || export_ir.is_some();
    if trace_addresses && (standalone || inspect || instruction_status || show_digests
        || measure_scans || profile_scans || slmp_endpoint.is_some()) {
        return Err("--trace-addresses はローカル試走で単独の出力形式として指定してください".into());
    }
    if standalone
        && (show_digests || measure_scans || profile_scans || inspect || instruction_status)
        || diagnostics > 1
        || diagnostics > 0 && (has_options || scan_override.is_some() || export_ir.is_some())
        || options.tree_from.is_some() && (list_members || mil_member.is_some())
        || slmp_fast && slmp_endpoint.is_none()
        || slmp_endpoint.is_some()
            && (standalone || inspect || instruction_status || measure_scans || profile_scans)
    {
        return Err(USAGE.to_owned());
    }
    if diagnostics > 0 {
        let archive = gx3sim_reader::archive::Archive::open(&path)?;
        if list_members {
            for member in archive.members() {
                println!("{}\t{}", member.size, member.name);
            }
        } else if let Some(member) = mil_member {
            let document = gx3sim_reader::inspect_mil(&archive, &member)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?
            );
        } else {
            let tree = options
                .tree_from
                .as_deref()
                .map(gx3sim_reader::tree::Tree::open)
                .transpose()?;
            let schedule = gx3sim_reader::project::schedule_with_tree(&archive, tree.as_ref())?;
            for (mode, row) in schedule
                .rows
                .iter()
                .map(|row| {
                    let mode = match schedule.triggers.get(&row.program_name) {
                        Some(gx3sim_ir::Trigger::FixedScan { .. }) => "fixed_scan",
                        Some(_) => "event",
                        None if schedule.initial.contains(&row.program_name) => "initial",
                        None => "scan",
                    };
                    (mode, row)
                })
                .chain(schedule.standby.iter().map(|row| ("standby", row)))
                .chain(schedule.zoom.iter().map(|row| ("zoom", row)))
            {
                println!(
                    "{}:{}:{}\t{mode}\t{:?}\t{}\t{}\t{}\t{}\t{}\t{}",
                    row.program_position,
                    row.block_position,
                    row.sheet_position,
                    row.language,
                    row.program_name,
                    row.block_name,
                    row.body_member,
                    row.mil_member,
                    row.row_id,
                    row.binding_evidence
                );
                for action in &row.inline_actions {
                    println!(
                        "{}:{}:{}\tinline-st\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                        row.program_position,
                        row.block_position,
                        row.sheet_position,
                        row.program_name,
                        row.block_name,
                        action.name,
                        action.body_member,
                        action.row_id,
                        action.local_id,
                        action.mil_id + 1,
                    );
                }
            }
            for (position, name, reason) in &schedule.skipped_programs {
                println!("{position}\toutside-scan\t{name}\t{reason}");
            }
        }
        return Ok(());
    }
    let preparation_started = measure_scans.then(Instant::now);
    let document = if gx3 || xml {
        let (converted, document) = project_input::convert(&path, options)?;
        #[cfg(gx3sim_private_regressions)]
        let (converted, document) = if private_warm_start {
            let mut converted = converted;
            private_warm_start::apply(&mut converted)?;
            let document = gx3sim_reader::decode(&converted)?;
            (converted, document)
        } else {
            (converted, document)
        };
        if let Some(output) = export_ir {
            // Reject engine-unobserved signatures before publishing an IR file.
            gx3sim_engine::Engine::new(&document)?;
            return project_input::write_ir(&output, &converted);
        }
        document
    } else {
        gx3sim_ir::read_ir(&path)?
    };
    if instruction_status {
        println!("LD/MIL 形式\t動作モデル\t対応セル\t未対応セル\t最初の未対応箇所");
        for ((signature, model), counts) in gx3sim_engine::audit::ld_instruction_status(&document) {
            println!(
                "{signature}\t{model}\t{}\t{}\t{}",
                counts.executable,
                counts.unsupported,
                counts.first_unsupported.as_deref().unwrap_or("-")
            );
        }
        return Ok(());
    }
    if inspect {
        let mut counts = BTreeMap::new();
        for sheet in &document.plan.sheets {
            *counts.entry(sheet.language.as_str()).or_insert(0) += 1;
        }
        if let Some(sfc) = &document.sfc {
            counts.insert("SFC", sfc.blocks.len());
        }
        let sheets = counts
            .iter()
            .map(|(language, count)| format!("{language} {count}"))
            .collect::<Vec<_>>()
            .join(" / ");
        println!(
            "実行 IR v{}（原本 {}、初期状態 {}）",
            document.version, document.source.name, document.trial.initial
        );
        println!(
            "実行順 {sheets}、周期 {} ms、{} スキャン",
            document.trial.scan_ms, document.trial.scans
        );
        return Ok(());
    }
    let scans = usize::try_from(document.trial.scans).map_err(|_| "スキャン回数が大きすぎます")?;
    let mut engine = gx3sim_engine::Engine::new(&document)?;
    if trace_addresses {
        for scan in 0..scans {
            let (result, trace) = engine.scan_with_address_trace();
            println!("{}", serde_json::json!({
                "scan":scan + 1,
                "virtual_ms": result.is_ok().then(|| (scan + 1) as f64 * document.trial.scan_ms),
                "status":if result.is_ok() {"completed"} else {"failed"},
                "error":result.as_ref().err(),
                "trace":trace,
            }));
            result?;
        }
        return Ok(());
    }
    if let Some(endpoint) = slmp_endpoint {
        // Labels come from the GX3's LabelData.db or from the XML; other inputs have none to offer.
        let labels = if xml {
            project_input::external_labels(&path, Some(&document.source.sha256))?
        } else if gx3 {
            project_input::external_labels(&path, Some(&document.source.sha256)).unwrap_or_else(|error| {
                eprintln!("SLMPのラベルアクセスは使えません: {error}");
                Vec::new()
            })
        } else {
            Vec::new()
        };
        return slmp::run(
            engine,
            labels,
            &endpoint,
            document.trial.scan_ms,
            scan_override,
            !slmp_fast,
            show_digests,
        );
    }
    if let Some(started) = preparation_started {
        println!(
            "試走準備の実測時間 {:.3} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
    let mut samples = Vec::new();
    let program_names = profile_scans.then(|| {
        document
            .plan
            .sheets
            .iter()
            .map(|sheet| {
                (
                    sheet.program_position,
                    sheet.program_name.as_deref().unwrap_or("-"),
                )
            })
            .collect::<BTreeMap<_, _>>()
    });
    for scan in 0..scans {
        if let Some(names) = &program_names {
            let started = Instant::now();
            let profile = engine.scan_profiled()?;
            let wall = started.elapsed();
            println!("内訳計測 {scan} 全体 {:.6} ms", wall.as_secs_f64() * 1000.0);
            println!(
                "内訳計測 {scan} 時計・入力 {:.6} ms",
                profile.clock_and_inputs.as_secs_f64() * 1000.0
            );
            for ((position, language), elapsed) in profile.programs {
                let name = names[&position];
                println!(
                    "内訳計測 {scan} プログラム {position} {name:?} {language} {:.6} ms",
                    elapsed.as_secs_f64() * 1000.0
                );
            }
        } else {
            let started = measure_scans.then(Instant::now);
            engine.scan()?;
            if let Some(started) = started {
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                println!("スキャン {scan} {elapsed:.6} ms");
                if scan != 0 {
                    samples.push(elapsed);
                }
            }
        }
        if show_digests {
            println!("END SHA-256 {scan} {}", engine.end_digest());
        }
        report_operation_warnings(None, scan, engine.operation_warnings());
    }
    if !samples.is_empty() {
        samples.sort_by(f64::total_cmp);
        let n = samples.len();
        let median = (samples[(n - 1) / 2] + samples[n / 2]) / 2.0;
        println!(
            "初回を除く {n} スキャン 最小 {:.6} / 中央値 {:.6} / 最大 {:.6} ms",
            samples[0],
            median,
            samples[n - 1]
        );
    }
    let sends = engine.send_attempts();
    if sends != 0 {
        println!("通信命令の送信試行（相手局なし） {sends} 回");
    }
    println!("試走 {scans} スキャン完了");
    Ok(())
}

fn save_plcopen(
    output: &std::path::Path,
    bytes: &[u8],
    report: &impl serde::Serialize,
) -> Result<(), String> {
    save_over(output, bytes, |_| false)?;
    println!("{}", serde_json::to_string_pretty(report).map_err(|err| err.to_string())?);
    Ok(())
}

/// Saves a file whole or not at all. One that is already there stays, unless `gives_way` takes
/// its content, and then it stays until the new one is complete.
fn save_over(
    output: &std::path::Path,
    bytes: &[u8],
    gives_way: impl Fn(&[u8]) -> bool,
) -> Result<(), String> {
    use std::io::Write;
    let directory = output.parent().filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(directory)
        .map_err(|err| format!("一時ファイルを作成できません: {err}"))?;
    temporary.write_all(bytes).map_err(|err| format!("GX3を書き込めません: {err}"))?;
    temporary.as_file().sync_all().map_err(|err| format!("GX3を保存できません: {err}"))?;
    let saved = if std::fs::read(output).is_ok_and(|old| gives_way(&old)) {
        temporary.persist(output)
    } else {
        temporary.persist_noclobber(output)
    };
    saved.map(|_| ()).map_err(|err| format!("GX3出力先 {output:?}: {err}"))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gx3sim: {error}");
            ExitCode::FAILURE
        }
    }
}

fn report_operation_warnings(
    station: Option<&str>,
    end: usize,
    warnings: &gx3sim_engine::OperationWarnings,
) {
    if let Some(first) = &warnings.first {
        let station = station.map(|name| format!("{name} ")).unwrap_or_default();
        eprintln!(
            "警告 {station}END {end}: 演算を {} 件スキップ（最初の発生箇所 {first}）",
            warnings.count
        );
    }
}
