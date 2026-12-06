//! Text that comes from outside (a link, its host, a rule or target name, script output) must be drawn
//! as plain text: Qt's `Text.AutoText` reads `?q=&lt;3` or `<img src=…>` as markup (DLG-HIS-02, PICK-09,
//! DLG-TST-02, SCR-07). A regression guard over the QML sources; no Qt runs.
//! An integration test cannot link this crate's Qt symbols, so it lives in the binary.

use std::fs;
use std::path::{Path, PathBuf};

/// Bindings whose value is text from outside; each needs `textFormat` in the same item.
const OUTSIDE_TEXT: [&str; 9] = [
    "modelData.host",
    "modelData.rest",
    "finalUrl",
    "stepRow.modelData.text",
    "backend.logs",
    "holder.name",
    "holder.shown.label",
    "row.entry.label",
    "view?.options",
];

/// Words that make an attached `QQC2.ToolTip.text` hold text from outside, which `WyeToolTip` must show.
const OUTSIDE_TIP: [&str; 5] = ["modelData", "label", "Url", "full", "name"];

/// Lines around a `text:` binding in which its item's `textFormat:` must appear.
const ITEM_REACH: usize = 8;

/// Every `.qml` file under `dir`, recursively.
///
/// # Panics
/// When a directory cannot be read.
fn qml_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).expect("qml directory is readable") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            found.extend(qml_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "qml") {
            found.push(path);
        }
    }
    found
}

/// The QML sources of this crate, as `(path, lines)`.
fn sources() -> Vec<(PathBuf, Vec<String>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("qml");
    qml_files(&root)
        .into_iter()
        .map(|path| {
            let lines = fs::read_to_string(&path)
                .expect("qml file is readable")
                .lines()
                .map(str::to_owned)
                .collect();
            (path, lines)
        })
        .collect()
}

#[test]
fn dlg_his_02_outside_text_labels_are_plain() {
    let mut missing = Vec::new();
    for (path, lines) in sources() {
        for (index, line) in lines.iter().enumerate() {
            let value = line.trim_start();
            if !value.starts_with("text:")
                || !OUTSIDE_TEXT.iter().any(|field| value.contains(field))
            {
                continue;
            }
            let from = index.saturating_sub(ITEM_REACH);
            let to = (index + ITEM_REACH).min(lines.len());
            if !lines[from..to]
                .iter()
                .any(|near| near.contains("textFormat:"))
            {
                missing.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "labels of outside text without textFormat: {missing:?}"
    );
}

#[test]
fn dlg_his_02_tooltips_of_outside_text_use_wye_tool_tip() {
    let mut attached = Vec::new();
    for (path, lines) in sources() {
        for (index, line) in lines.iter().enumerate() {
            let value = line.trim_start();
            let Some(binding) = value.strip_prefix("QQC2.ToolTip.text:") else {
                continue;
            };
            if OUTSIDE_TIP.iter().any(|word| binding.contains(word)) {
                attached.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert!(
        attached.is_empty(),
        "attached ToolTip.text with outside text: {attached:?}"
    );
}
