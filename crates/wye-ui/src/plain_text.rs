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

/// Files that show outside text in a tooltip, and so must keep `WyeToolTip`.
const TOOLTIP_HOSTS: [&str; 5] = [
    "picker/PickerTile.qml",
    "picker/PickerUrlLine.qml",
    "components/WyeTargetRow.qml",
    "history/HistoryRow.qml",
    "rules/RuleList.qml",
];

/// The number of leading spaces of `line`.
fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Whether the QML item that holds line `index` of `lines` sets `textFormat`
/// to plain text on one of its own lines: the lines between the enclosing
/// braces that sit at the indent of `lines[index]`.
fn item_is_plain(lines: &[String], index: usize) -> bool {
    let own = indent(&lines[index]);
    let start = (0..index)
        .rev()
        .find(|&at| indent(&lines[at]) < own && lines[at].trim_end().ends_with('{'))
        .unwrap_or(0);
    let end = (index..lines.len())
        .find(|&at| indent(&lines[at]) < own && lines[at].trim_start().starts_with('}'))
        .unwrap_or(lines.len());
    lines[start..end].iter().any(|line| {
        indent(line) == own
            && line
                .trim_start()
                .strip_prefix("textFormat:")
                .is_some_and(|value| value.trim() == "Text.PlainText")
    })
}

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
            if !item_is_plain(&lines, index) {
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

/// The tooltip test only sees an attached `ToolTip.text`; deleting the
/// `WyeToolTip` that replaced it must fail too.
#[test]
fn dlg_his_02_the_hosts_of_outside_tooltips_keep_wye_tool_tip() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("qml");
    let lost: Vec<_> = TOOLTIP_HOSTS
        .iter()
        .filter(|name| {
            !fs::read_to_string(root.join(name))
                .expect("qml file is readable")
                .contains("WyeToolTip {")
        })
        .collect();
    assert_eq!(lost.len(), 0, "files without a WyeToolTip: {lost:?}");
}

/// A neighbouring label's `textFormat` must not satisfy another item.
#[test]
fn dlg_his_02_a_plain_neighbour_does_not_make_an_item_plain() {
    let lines: Vec<String> = [
        "Row {",
        "    Label {",
        "        textFormat: Text.PlainText",
        "        text: modelData.host",
        "    }",
        "    Label {",
        "        text: modelData.rest",
        "    }",
        "}",
    ]
    .map(str::to_owned)
    .to_vec();
    assert!(item_is_plain(&lines, 3));
    assert!(!item_is_plain(&lines, 6));
}
