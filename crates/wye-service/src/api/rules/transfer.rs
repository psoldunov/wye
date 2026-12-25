//! Rules files (RUL-02): export every rule with its script, import rules at
//! the end of the list. Blocking file work.
//!
//! A rule's script lives in `rules/<rule-id>.js` next to `config.toml`
//! (12-data-model.md, "Storage"). An imported rule with a script gets a new
//! ID so its script has a file of its own.

use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use wye_api::Error;
use wye_api::actions::ScriptScope;
use wye_core::Rule;
use wye_core::rules_file::{self, BundledRule, Imported, Problem};

use crate::api::scripts::ScriptFiles;

/// RUL-02: serialize `rules` with their sources from `scripts`, except
/// sources whose IDs are shared by multiple rules (RUL-25).
///
/// # Errors
///
/// `Failed` when a script cannot be read or the file cannot be written.
pub(crate) fn export(rules: &[Rule], scripts: &ScriptFiles) -> Result<String, Error> {
    let mut seen = BTreeSet::new();
    let ambiguous: BTreeSet<_> = rules
        .iter()
        .filter_map(|rule| {
            let id = rule.id.as_ref()?;
            (!seen.insert(id)).then_some(id)
        })
        .collect();
    let bundled = rules
        .iter()
        .map(|rule| {
            Ok(BundledRule {
                rule: rule.clone(),
                script: if rule.id.as_ref().is_some_and(|id| ambiguous.contains(id)) {
                    None
                } else {
                    read_script(scripts, rule)?
                },
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    rules_file::export(&bundled)
        .map_err(|error| Error::failed(format!("cannot write the rules file: {error}")))
}

/// The script of `rule` in `scripts`, read the way the pipeline reads it: a
/// rule ID that cannot name a file (`../transform`, say) has no script.
///
/// # Errors
///
/// `Failed` when the script cannot be read.
fn read_script(scripts: &ScriptFiles, rule: &Rule) -> Result<Option<String>, Error> {
    let Some(id) = &rule.id else {
        return Ok(None);
    };
    match scripts.read(&ScriptScope::Rule(id.clone())) {
        Err(Error::InvalidArgs(reason)) => {
            tracing::warn!(%reason, "exporting a rule without its script");
            Ok(None)
        }
        other => other,
    }
}

/// Read a rules file.
///
/// # Errors
///
/// `InvalidArgs` when the text is not a rules file, or when no rule in it
/// can be imported (the message lists why).
pub(crate) fn read(text: &str) -> Result<Imported, Error> {
    let imported =
        rules_file::import(text).map_err(|error| Error::invalid_args(error.to_string()))?;
    if imported.rules.is_empty() && !imported.skipped.is_empty() {
        let problems: Vec<String> = imported
            .skipped
            .iter()
            .map(|skipped| {
                let problem = match &skipped.problem {
                    Problem::Unreadable(error) => error.clone(),
                    Problem::Invalid(errors) => errors
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                };
                format!("rule {}: {problem}", skipped.position)
            })
            .collect();
        return Err(Error::invalid_args(problems.join("\n")));
    }
    Ok(imported)
}

/// Imported rules ready to be saved.
#[derive(Debug)]
pub(crate) struct Placed {
    /// The rules, in the file's order.
    pub rules: Vec<Rule>,
    /// The script files written for them, to [`discard`] when saving fails.
    pub written: Vec<PathBuf>,
}

/// The imported rules, ready to append to `existing`: a rule with a script
/// gets an ID no other rule or script file uses, and its script is written
/// to a new file under `scripts`.
///
/// # Errors
///
/// `Failed` when a script cannot be written; the ones already written are
/// removed.
pub(crate) fn place(
    imported: Vec<BundledRule>,
    existing: &[Rule],
    scripts: &Path,
) -> Result<Placed, Error> {
    let mut taken: BTreeSet<String> = existing.iter().filter_map(|rule| rule.id.clone()).collect();
    let mut written = Vec::new();
    let rules = imported
        .into_iter()
        .map(|bundled| {
            let Some(script) = bundled.script else {
                return Ok(bundled.rule);
            };
            let (id, path) = create_script(&mut taken, scripts, &script)?;
            written.push(path);
            Ok(Rule {
                id: Some(id),
                ..bundled.rule
            })
        })
        .collect::<Result<Vec<_>, Error>>();
    match rules {
        Ok(rules) => Ok(Placed { rules, written }),
        Err(error) => {
            discard(&written);
            Err(error)
        }
    }
}

/// Write `script` to the file of a rule ID that neither `taken` nor the
/// directory `scripts` uses, and take the ID. Returns the ID and the file.
///
/// # Remarks
///
/// An existing file is never replaced: two imports may pick the same ID at
/// once. The directory is made before the search, since a file in its place
/// reads as "already exists" too and would never end it.
///
/// # Errors
///
/// `Failed` when the directory or the file cannot be written.
fn create_script(
    taken: &mut BTreeSet<String>,
    scripts: &Path,
    script: &str,
) -> Result<(String, PathBuf), Error> {
    let failed = |path: &Path, error: &io::Error| {
        Error::failed(format!("cannot write {}: {error}", path.display()))
    };
    std::fs::create_dir_all(scripts).map_err(|error| failed(scripts, &error))?;
    loop {
        let id = free_id(taken, scripts);
        taken.insert(id.clone());
        let path = scripts.join(format!("{id}.js"));
        match write_new(&path, script.as_bytes()) {
            Ok(()) => return Ok((id, path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failed(&path, &error)),
        }
    }
}

/// Create the owner-only file `path` holding `bytes`.
///
/// # Errors
///
/// `AlreadyExists` when something is there already; otherwise the error from
/// writing, after the new file is removed.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .inspect_err(|_| discard(&[path.to_owned()]))
}

/// Remove script files an import wrote and then could not use. Failures are
/// logged.
pub(crate) fn discard(written: &[PathBuf]) {
    for path in written {
        if let Err(error) = std::fs::remove_file(path) {
            tracing::warn!(path = %path.display(), %error, "cannot remove an unused script");
        }
    }
}

/// `rules` with `rule-<n>` given to every rule without an ID, so each saved
/// rule can own a script file (RUL-25). Rules that have one keep it.
pub(crate) fn with_ids(rules: Vec<Rule>, scripts: &Path) -> Vec<Rule> {
    let mut taken: BTreeSet<String> = rules.iter().filter_map(|rule| rule.id.clone()).collect();
    rules
        .into_iter()
        .map(|rule| {
            if rule.id.is_some() {
                return rule;
            }
            let id = free_id(&taken, scripts);
            taken.insert(id.clone());
            Rule {
                id: Some(id),
                ..rule
            }
        })
        .collect()
}

/// `rule-<n>` for the smallest `n` no rule and no script file uses.
fn free_id(taken: &BTreeSet<String>, scripts: &Path) -> String {
    (1..=u32::MAX)
        .map(|n| format!("rule-{n}"))
        .find(|id| !taken.contains(id) && !scripts.join(format!("{id}.js")).exists())
        .unwrap_or_else(|| "rule".to_owned())
}

/// A rules file with one rule and its script.
#[cfg(test)]
pub(super) const FILE: &str = r#"
format = "wye-rules"
version = 1

[[rule]]
name = "GitHub"
target = { picker = true }
url-matchers = [{ kind = "domain", pattern = "github.com" }]
transform = true
script = "export default (url) => url;"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_and_its_script_round_trip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let files = ScriptFiles::beside(&dir.path().join("config.toml"));
        let scripts = files.rules_dir();
        let imported = read(FILE).expect("a rules file");
        let rules = place(imported.rules, &[], &scripts).expect("placed").rules;
        assert_eq!(rules[0].id.as_deref(), Some("rule-1"));
        assert!(scripts.join("rule-1.js").is_file());

        let exported = export(&rules, &files).expect("exported");
        let again = read(&exported).expect("a rules file");
        assert_eq!(
            again.rules[0].script.as_deref(),
            Some("export default (url) => url;")
        );
        assert_eq!(again.rules[0].rule.name, "GitHub");
    }

    /// RUL-02: an ID that is not a file name never reads another file.
    #[test]
    fn a_rule_id_cannot_reach_outside_the_rules_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let files = ScriptFiles::beside(&dir.path().join("config.toml"));
        std::fs::create_dir_all(files.rules_dir()).expect("dir");
        std::fs::write(dir.path().join("transform.js"), "secret").expect("written");
        let imported = read(FILE).expect("a rules file");
        let rule = Rule {
            id: Some("../transform".to_owned()),
            ..imported.rules[0].rule.clone()
        };
        assert!(matches!(read_script(&files, &rule), Ok(None)));
    }

    #[test]
    fn ids_in_use_are_skipped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let scripts = dir.path().join("rules");
        std::fs::create_dir_all(&scripts).expect("dir");
        std::fs::write(scripts.join("rule-2.js"), "").expect("written");
        let taken = BTreeSet::from(["rule-1".to_owned()]);
        assert_eq!(free_id(&taken, &scripts), "rule-3");
    }

    /// RUL-02: a name the ID search takes for free but something occupies (a
    /// dangling link here, another import's file in a race) is not replaced.
    #[test]
    fn rul02_an_import_never_replaces_a_script_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let scripts = dir.path().join("rules");
        std::fs::create_dir_all(&scripts).expect("dir");
        let target = dir.path().join("elsewhere.js");
        std::os::unix::fs::symlink(&target, scripts.join("rule-1.js")).expect("linked");
        let imported = read(FILE).expect("a rules file");
        let placed = place(imported.rules, &[], &scripts).expect("placed");
        assert_eq!(placed.rules[0].id.as_deref(), Some("rule-2"));
        assert!(!target.exists(), "nothing written through the link");
    }

    #[test]
    fn a_file_without_usable_rules_is_invalid() {
        assert!(matches!(read("x = 1"), Err(Error::InvalidArgs(_))));
        let broken = "format = \"wye-rules\"\nversion = 1\n[[rule]]\nenabled = true\n";
        assert!(matches!(read(broken), Err(Error::InvalidArgs(_))));
    }
}
