fn main() {
    let attributes = tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "pick_multi_files",
            "validate_multi_setup",
            "stage_multi_setup",
        ]),
    );
    let attributes = if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let icon = windows_icon();
        attributes.windows_attributes(tauri_build::WindowsAttributes::new().window_icon_path(icon))
    } else {
        attributes
    };
    tauri_build::try_build(attributes).expect("SCAN-monitorのリソースを生成できません");
}

fn windows_icon() -> std::path::PathBuf {
    let png = include_bytes!("icons/icon.png");
    let mut ico = vec![0, 0, 1, 0, 1, 0]; // One PNG image in an ICO container.
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert!((1..=256).contains(&width) && (1..=256).contains(&height));
    ico.extend([width as u8, height as u8, 0, 0, 1, 0, 32, 0]);
    ico.extend((png.len() as u32).to_le_bytes());
    ico.extend(22u32.to_le_bytes());
    ico.extend(png);
    let path = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("scan-monitor.ico");
    std::fs::write(&path, ico).expect("Windowsアイコンを保存できません");
    path
}
