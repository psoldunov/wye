//! `Exec` command lines: tokenising, field codes and where the URL and
//! launch flags go ([Desktop Entry Specification, "The Exec key"]).
//!
//! The value handed to [`ExecTemplate::parse`] must already have had the
//! key file's string escapes applied (as [`crate::DesktopEntry::exec`] has);
//! the specification applies those before the quoting rules here.
//!
//! [Desktop Entry Specification, "The Exec key"]: https://specifications.freedesktop.org/desktop-entry-spec/latest/exec-variables.html

use std::borrow::Cow;
use std::path::Path;

use url::Url;

use crate::entry::DesktopEntry;

/// Flatpak's markers around forwarded URIs (`@@u %u @@`) and files
/// (`@@ %f @@`). Launch flags go in front of the opening marker so the
/// markers keep enclosing only the URL.
const FLATPAK_OPEN_MARKERS: [&str; 2] = ["@@u", "@@"];

/// The longest short-option cluster read as holding a command option
/// (`-c`, `-lc`, `-xlic`); longer single-dash words are options of their own.
const MAX_FLAG_CLUSTER: usize = 5;

/// A tokenised `Exec` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecTemplate {
    args: Vec<Arg>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Arg {
    pieces: Vec<Piece>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    /// `%u` or `%U`: the first URL or file code receives the link.
    Url,
    /// `%f` or `%F`: as [`Piece::Url`], but a local `file:` link is passed
    /// as its filesystem path.
    File,
    /// `%i`.
    Icon,
    /// `%c`.
    Name,
    /// `%k`.
    Location,
    /// Deprecated, repeated or unknown field codes, which expand to nothing.
    Dropped,
}

/// What `%i`, `%c` and `%k` expand to.
#[derive(Debug, Clone, Copy)]
pub struct ExecContext<'a> {
    pub name: &'a str,
    pub icon: Option<&'a str>,
    pub location: &'a Path,
}

impl<'a> ExecContext<'a> {
    /// The context of `entry`'s own `Exec` line.
    #[must_use]
    pub fn from_entry(entry: &'a DesktopEntry) -> Self {
        Self {
            name: &entry.name,
            icon: entry.icon.as_deref(),
            location: &entry.path,
        }
    }
}

/// An `Exec` value that cannot be tokenised.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    #[error("Exec has an unterminated double quote")]
    UnterminatedQuote,
    #[error("Exec is empty")]
    Empty,
    /// The executable word is empty or contains a field code (LAUNCH-01).
    #[error("Exec must start with a nonempty literal executable")]
    InvalidProgram,
    /// A URL or file field code is part of a command another program parses:
    /// its argument holds whitespace (`sh -c "app %u"`) or follows `-c`
    /// (`sh -c %u`). A link pasted there would run as code (LAUNCH-01).
    #[error("Exec puts the link into a command, where it could run as code")]
    LinkInCommand,
}

#[cfg(test)]
thread_local! {
    /// Counts parse calls on this test thread for inventory regressions.
    pub(crate) static PARSE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl ExecTemplate {
    /// Tokenises an `Exec` value.
    ///
    /// Outside quotes, arguments split on whitespace and a backslash takes
    /// the next character literally. Inside double quotes, `\"`, `` \` ``,
    /// `\$` and `\\` are escapes. `%%` is a literal `%`.
    ///
    /// # Errors
    ///
    /// Returns [`ExecError`] for an unterminated quote, an empty line, an
    /// invalid executable word, or a link field in a command argument.
    pub fn parse(exec: &str) -> Result<Self, ExecError> {
        #[cfg(test)]
        PARSE_COUNT.set(PARSE_COUNT.get() + 1);
        let mut tokenizer = Tokenizer::default();
        let mut chars = exec.chars();
        while let Some(c) = chars.next() {
            tokenizer.feed(c, &mut chars);
        }
        tokenizer.finish()
    }

    /// True when the line has a `%u`/`%U`/`%f`/`%F` field code.
    #[must_use]
    pub fn has_url_field(&self) -> bool {
        self.url_index().is_some()
    }

    /// The literal text of every argument with field codes left out, for
    /// inspecting the program and its options (DISC-04).
    #[must_use]
    pub fn words(&self) -> Vec<String> {
        self.args
            .iter()
            .map(|arg| {
                arg.pieces
                    .iter()
                    .filter_map(|piece| match piece {
                        Piece::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect()
            })
            .collect()
    }

    /// Expands the line into a program and its arguments (LAUNCH-01).
    ///
    /// `flags` go immediately before the URL argument, or before Flatpak's
    /// `@@u` marker when one precedes it. Without a URL field code, the flags
    /// and then the URL are appended. An empty `url` starts the app without
    /// a link (TRAY-20): a field code alone is removed, as for any field
    /// code that expands to nothing, and nothing is appended.
    #[must_use]
    pub fn expand(&self, context: &ExecContext<'_>, url: &str, flags: &[String]) -> Vec<String> {
        let url_index = self.url_index();
        let before_url = url_index.and_then(|index| index.checked_sub(1));
        let insert_at = match before_url {
            Some(marker) if self.args.get(marker).is_some_and(Arg::is_flatpak_marker) => marker,
            _ => url_index.unwrap_or(self.args.len()),
        };
        let mut out = Vec::with_capacity(self.args.len() + flags.len() + 1);
        for (index, arg) in self.args.iter().enumerate() {
            if index == insert_at {
                out.extend(flags.iter().cloned());
            }
            arg.expand_into(context, url, &mut out);
        }
        if insert_at == self.args.len() {
            out.extend(flags.iter().cloned());
        }
        if url_index.is_none() && !url.is_empty() {
            out.push(url.to_owned());
        }
        out
    }

    /// The index of the argument that receives the link, if any.
    fn url_index(&self) -> Option<usize> {
        self.args.iter().position(Arg::takes_link)
    }
}

impl Arg {
    /// True when this argument has the field code that receives the link.
    fn takes_link(&self) -> bool {
        self.pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Url | Piece::File))
    }

    /// True when the link would be pasted into an argument holding
    /// whitespace, that is, into a command another program parses.
    fn pastes_link_into_command(&self) -> bool {
        self.takes_link()
            && self.pieces.iter().any(
                |piece| matches!(piece, Piece::Text(text) if text.contains(char::is_whitespace)),
            )
    }

    /// True for a literal `-` or `+` option that may precede an interpreter
    /// command.
    fn is_option(&self) -> bool {
        matches!(self.pieces.as_slice(), [Piece::Text(text)]
            if text.starts_with(['-', '+']) && text.len() > 1)
    }

    /// How many following words a short option takes as values: one for each
    /// `o` or `O` in a cluster such as `-o`, `+O` or `-eo`.
    fn option_values(&self) -> usize {
        let [Piece::Text(text)] = self.pieces.as_slice() else {
            return 0;
        };
        text.strip_prefix(['-', '+'])
            .filter(|flags| {
                flags.len() <= MAX_FLAG_CLUSTER
                    && flags.chars().all(|flag| flag.is_ascii_alphabetic())
            })
            .map_or(0, |flags| flags.matches(['o', 'O']).count())
    }

    /// True for the option after which an interpreter reads a command: `-c`,
    /// alone or in a short cluster such as `-lc` or `-ce`.
    fn takes_command(&self) -> bool {
        matches!(self.pieces.as_slice(), [Piece::Text(text)] if text
        .strip_prefix('-')
        .is_some_and(|flags| {
            flags.len() <= MAX_FLAG_CLUSTER
                && flags.contains('c')
                && flags.chars().all(|flag| flag.is_ascii_alphabetic())
        }))
    }

    /// True for Flatpak's `@@u` and `@@` forwarding markers.
    fn is_flatpak_marker(&self) -> bool {
        matches!(self.pieces.as_slice(), [Piece::Text(text)] if FLATPAK_OPEN_MARKERS.contains(&text.as_str()))
    }

    /// Appends this argument, with its field codes expanded for `context`
    /// and `url`, to `out`; nothing when only empty field codes made it up.
    fn expand_into(&self, context: &ExecContext<'_>, url: &str, out: &mut Vec<String>) {
        if self.pieces == [Piece::Icon] {
            if let Some(icon) = context.icon.filter(|icon| !icon.is_empty()) {
                out.push("--icon".to_owned());
                out.push(icon.to_owned());
            }
            return;
        }
        let mut value = String::new();
        let mut has_text = false;
        for piece in &self.pieces {
            match piece {
                Piece::Text(text) => {
                    has_text = true;
                    value.push_str(text);
                }
                Piece::Url => value.push_str(url),
                Piece::File => value.push_str(&file_argument(url)),
                Piece::Icon => value.push_str(context.icon.unwrap_or_default()),
                Piece::Name => value.push_str(context.name),
                Piece::Location => value.push_str(&context.location.to_string_lossy()),
                Piece::Dropped => {}
            }
        }
        // An argument made only of field codes that expanded to nothing is
        // removed; a literal empty argument (`""`) is kept.
        if has_text || !value.is_empty() {
            out.push(value);
        }
    }
}

/// True when the argument that receives the link in `args` can be the
/// command for a `-c` option, including when literal options and their
/// values intervene.
fn link_follows_command_flag(args: &[Arg]) -> bool {
    let mut expects_command = false;
    let mut values = 0;
    for arg in args.iter().skip(1) {
        if expects_command && arg.takes_link() {
            return true;
        }
        if values > 0 {
            values -= 1;
            continue;
        }
        expects_command = arg.takes_command() || expects_command && arg.is_option();
        if expects_command {
            values = arg.option_values();
        }
    }
    false
}

/// What `%f` receives for `url`: the filesystem path of a local `file:`
/// link, else the link unchanged (also when the path is not UTF-8).
fn file_argument(url: &str) -> Cow<'_, str> {
    Url::parse(url)
        .ok()
        .filter(|parsed| parsed.scheme() == "file")
        .and_then(|parsed| parsed.to_file_path().ok())
        .and_then(|path| path.into_os_string().into_string().ok())
        .map_or(Cow::Borrowed(url), Cow::Owned)
}

#[derive(Default)]
struct Tokenizer {
    args: Vec<Arg>,
    pieces: Vec<Piece>,
    text: String,
    started: bool,
    in_quotes: bool,
    url_seen: bool,
}

impl Tokenizer {
    /// Consumes `c`, taking the following character from `rest` for escapes
    /// and field codes.
    fn feed(&mut self, c: char, rest: &mut std::str::Chars<'_>) {
        if !self.in_quotes && c.is_ascii_whitespace() {
            self.end_arg();
            return;
        }
        self.started = true;
        match c {
            '"' => self.in_quotes = !self.in_quotes,
            '\\' => match rest.next() {
                // Inside quotes only `"`, `` ` ``, `$` and `\` are escapes.
                Some(next) if self.in_quotes && !matches!(next, '"' | '`' | '$' | '\\') => {
                    self.text.push('\\');
                    self.text.push(next);
                }
                Some(next) => self.text.push(next),
                None => self.text.push('\\'),
            },
            '%' => match rest.next() {
                // `%%`, or a lone `%` at the end, is a literal percent sign.
                Some('%') | None => self.text.push('%'),
                Some(code) => {
                    let piece = self.field_code(code);
                    self.push_text();
                    self.pieces.push(piece);
                }
            },
            _ => self.text.push(c),
        }
    }

    /// The piece `%code` stands for; only the first URL or file code keeps
    /// its meaning.
    fn field_code(&mut self, code: char) -> Piece {
        match code {
            'u' | 'U' if !self.url_seen => {
                self.url_seen = true;
                Piece::Url
            }
            'f' | 'F' if !self.url_seen => {
                self.url_seen = true;
                Piece::File
            }
            'i' => Piece::Icon,
            'c' => Piece::Name,
            'k' => Piece::Location,
            // %d %D %n %N %v %m are deprecated; anything else is invalid.
            _ => Piece::Dropped,
        }
    }

    /// Moves the pending literal text into the current argument.
    fn push_text(&mut self) {
        if !self.text.is_empty() {
            self.pieces
                .push(Piece::Text(std::mem::take(&mut self.text)));
        }
    }

    /// Closes the current argument, if one was started.
    fn end_arg(&mut self) {
        if !self.started {
            return;
        }
        if self.pieces.is_empty() || !self.text.is_empty() {
            self.pieces
                .push(Piece::Text(std::mem::take(&mut self.text)));
        }
        self.args.push(Arg {
            pieces: std::mem::take(&mut self.pieces),
        });
        self.started = false;
    }

    /// The template the consumed characters make up.
    ///
    /// # Errors
    ///
    /// The [`ExecError`] cases of [`ExecTemplate::parse`].
    fn finish(mut self) -> Result<ExecTemplate, ExecError> {
        if self.in_quotes {
            return Err(ExecError::UnterminatedQuote);
        }
        self.end_arg();
        let Some(program) = self.args.first() else {
            return Err(ExecError::Empty);
        };
        if !matches!(program.pieces.as_slice(), [Piece::Text(text)] if !text.is_empty()) {
            return Err(ExecError::InvalidProgram);
        }
        if self.args.iter().any(Arg::pastes_link_into_command)
            || link_follows_command_flag(&self.args)
        {
            return Err(ExecError::LinkInCommand);
        }
        Ok(ExecTemplate { args: self.args })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const URL: &str = "https://example.com/a b";

    /// An expansion context for an entry at `path`.
    fn context(path: &Path) -> ExecContext<'_> {
        ExecContext {
            name: "Firefox",
            icon: Some("firefox"),
            location: path,
        }
    }

    /// `exec` expanded with [`URL`] and `flags`.
    fn run(exec: &str, flags: &[&str]) -> Vec<String> {
        let path = PathBuf::from("/apps/firefox.desktop");
        let flags: Vec<String> = flags.iter().map(|f| (*f).to_owned()).collect();
        ExecTemplate::parse(exec)
            .unwrap()
            .expand(&context(&path), URL, &flags)
    }

    #[test]
    fn places_url_and_flags() {
        assert_eq!(
            run("firefox --name firefox %u", &["--private-window"]),
            vec!["firefox", "--name", "firefox", "--private-window", URL]
        );
        assert_eq!(
            run("/usr/bin/google-chrome-stable %U", &[]),
            vec!["/usr/bin/google-chrome-stable", URL]
        );
        assert_eq!(
            run("app --flag", &["--new-window"]),
            vec!["app", "--flag", "--new-window", URL]
        );
        assert_eq!(
            run("app --url=%u", &[]),
            vec!["app".to_owned(), format!("--url={URL}")]
        );
    }

    #[test]
    fn an_empty_url_starts_the_app_without_a_link_tray_20() {
        let path = PathBuf::from("/apps/firefox.desktop");
        let expand = |exec: &str, flags: &[String]| {
            ExecTemplate::parse(exec)
                .unwrap()
                .expand(&context(&path), "", flags)
        };
        let private = ["--private-window".to_owned()];
        assert_eq!(
            expand("firefox --name firefox %u", &private),
            vec!["firefox", "--name", "firefox", "--private-window"]
        );
        assert_eq!(expand("app --flag", &[]), vec!["app", "--flag"]);
        assert_eq!(
            expand("flatpak run --file-forwarding org.app @@u %u @@", &[]),
            vec![
                "flatpak",
                "run",
                "--file-forwarding",
                "org.app",
                "@@u",
                "@@"
            ]
        );
    }

    #[test]
    fn keeps_flatpak_markers_around_url() {
        let exec = "/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=firefox \
                    --file-forwarding org.mozilla.firefox @@u %u @@";
        let args = run(exec, &["--profile", "/p"]);
        let tail: Vec<&str> = args
            .iter()
            .rev()
            .take(6)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            vec!["org.mozilla.firefox", "--profile", "/p", "@@u", URL, "@@"]
        );
    }

    #[test]
    fn handles_quotes_and_escapes() {
        assert_eq!(
            run(r#""/opt/My App/app" "a \"q\" \$x \\ \n" %u"#, &[]),
            vec!["/opt/My App/app", r#"a "q" $x \ \n"#, URL]
        );
        assert_eq!(run(r#"app "" %u"#, &[]), vec!["app", "", URL]);
        assert_eq!(run(r"app a\ b 100%%", &[]), vec!["app", "a b", "100%", URL]);
        assert_eq!(
            ExecTemplate::parse(r#"app "open"#),
            Err(ExecError::UnterminatedQuote)
        );
        assert_eq!(ExecTemplate::parse("   "), Err(ExecError::Empty));
    }

    #[test]
    fn expands_other_field_codes() {
        assert_eq!(
            run("app %i --title %c --from %k %u", &[]),
            vec![
                "app",
                "--icon",
                "firefox",
                "--title",
                "Firefox",
                "--from",
                "/apps/firefox.desktop",
                URL
            ]
        );
        let path = PathBuf::from("/x.desktop");
        let no_icon = ExecContext {
            icon: None,
            ..context(&path)
        };
        let args = ExecTemplate::parse("app %i %u")
            .unwrap()
            .expand(&no_icon, URL, &[]);
        assert_eq!(args, vec!["app", URL]);
    }

    #[test]
    fn drops_deprecated_and_repeated_codes() {
        assert_eq!(run("app %d %D %n %N %v %m %u %U", &[]), vec!["app", URL]);
        assert_eq!(run("app %f", &[]), vec!["app", URL]);
    }

    #[test]
    fn launch_01_a_link_never_lands_inside_a_command_argument() {
        for exec in [
            r#"sh -c "firejail firefox %u""#,
            r#"sh -c "app '%f'""#,
            r"sh -c firefox\ %u",
            r#"sh -c "%U --new-tab""#,
            r#"sh -c "%u""#,
            r#"sh -c "firefox\${IFS}%u""#,
            "bash -lc %u",
            "sh -ce %u",
            "bash -c -x %u",
            "sh -c -- %f",
            "bash -c -o pipefail %u",
            "bash -c +o posix %u",
            "bash -c -O extglob %u",
            "bash -c +O extglob %u",
            "bash -co pipefail %u",
            "bash -c -oO pipefail extglob %u",
            "bash -xlic %u",
            "bash -xelic %u",
        ] {
            assert_eq!(
                ExecTemplate::parse(exec),
                Err(ExecError::LinkInCommand),
                "{exec}"
            );
        }
        assert_eq!(run(r#"app "%u""#, &[]), vec!["app", URL]);
        assert_eq!(run("app --sync %u", &[]), vec!["app", "--sync", URL]);
        assert_eq!(run("app -o name %u", &[]), vec!["app", "-o", "name", URL]);
        assert_eq!(
            run("app -c file name %u", &[]),
            vec!["app", "-c", "file", "name", URL]
        );
        assert_eq!(
            run(r#"sh -c "exec app \"\$@\"" sh %u"#, &[]),
            vec!["sh", "-c", r#"exec app "$@""#, "sh", URL]
        );
    }

    #[test]
    fn def_07_file_codes_receive_paths_and_url_codes_receive_links() {
        let path = PathBuf::from("/x.desktop");
        let expand = |exec: &str, url: &str| {
            ExecTemplate::parse(exec)
                .unwrap()
                .expand(&context(&path), url, &[])
        };
        let file = "file:///home/u/My%20Page.html";
        assert_eq!(expand("app %f", file), vec!["app", "/home/u/My Page.html"]);
        assert_eq!(expand("app %F", file), vec!["app", "/home/u/My Page.html"]);
        assert_eq!(expand("app %u", file), vec!["app", file]);
        assert_eq!(
            expand("app %f", "https://example.com/a%20b"),
            vec!["app", "https://example.com/a%20b"]
        );
    }

    /// LAUNCH-01: command templates require a nonempty literal executable.
    #[test]
    fn launch_01_requires_a_literal_executable() {
        for exec in [
            "%f",
            "prefix-%u",
            "%d app %u",
            r#""" app %u"#,
            "%c %u",
            "%i app %u",
        ] {
            assert_eq!(
                ExecTemplate::parse(exec),
                Err(ExecError::InvalidProgram),
                "{exec}"
            );
        }
        assert_eq!(
            run(r#""/opt/My App/app" %f"#, &[]),
            vec!["/opt/My App/app", URL]
        );
    }

    #[test]
    fn reports_words() {
        let template = ExecTemplate::parse("env A=1 /usr/bin/brave %U").unwrap();
        assert_eq!(template.words(), vec!["env", "A=1", "/usr/bin/brave", ""]);
        assert!(template.has_url_field());
    }
}
