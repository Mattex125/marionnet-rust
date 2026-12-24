// The documents of a project: the exam archive of a guest.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Ported from `treeview_documents.ml` (`import_exam_documents` and what it calls) and the
//! exam branch of `gracefully_shutdown_right_now` (`machine.ml`, `router.ml`). In exam mode,
//! the graceful stop of a machine or a router archives into the documents of the project what
//! its session left behind: the end-of-session report and the command history (written by the
//! guest into its hostfs), the console journal, and a readable copy of the terminal recording
//! (both written by Marionnet on the host). Each import is guarded by the existence of its file.
//!
//! The copies live in `<root>/states`, named `document-<random><extension>`, read-only; the
//! documents treeview gets one row per copy. Adding rows does not mark the project as changed
//! (the oracle's treeviews do not either): `close --save` is what writes them to the `.mar`.

use crate::project::State;
use crate::treeview::Item;
use crate::uml::guest_file;
use std::path::{Path, PathBuf};

/// `file_to_format`: the formats the documents treeview knows, by file name.
fn file_to_format(path: &Path) -> Option<&'static str> {
    let p = path.display().to_string();
    let ends = |xs: &[&str]| xs.iter().any(|x| p.ends_with(x));
    if ends(&[".html", ".htm", ".HTML", ".HTM"]) {
        Some("html")
    } else if ends(&[
        ".md",
        ".MD",
        ".markdown",
        ".text",
        ".txt",
        ".log",
        ".LOG",
        "readme",
        "lisezmoi",
        ".TEXT",
        ".TXT",
        "README",
        "LISEZMOI",
    ]) {
        Some("text")
    } else if ends(&[".ps", ".eps", ".PS", ".EPS"]) {
        Some("ps")
    } else if ends(&[".dvi", ".DVI"]) {
        Some("dvi")
    } else if ends(&[".pdf", ".PDF"]) {
        Some("pdf")
    } else {
        None
    }
}

/// The extension a copy keeps: lower-cased, and only when it is a plain word.
fn kept_suffix(path: &Path) -> String {
    let e = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.';
    if !e.is_empty() && e.len() <= 12 && e.chars().all(plain) {
        e
    } else {
        String::new()
    }
}

/// `import_file`: a fresh `document-<n><ext>` in the documents directory, copied (or moved)
/// from `path`, then made read-only. Returns its name and its format, or why there is none.
fn import_file(
    st: &mut State,
    path: &Path,
    move_it: bool,
) -> Result<(String, &'static str), String> {
    if !st.loaded() {
        return Err(crate::project::NOT_LOADED.into());
    }
    if !path.is_file() && path.exists() {
        return Err(format!("{} is not a file", path.display()));
    }
    let format = file_to_format(path).ok_or(
        "This kind of document cannot be imported (PDF, PostScript, DVI, HTML, text, Markdown)",
    )?;
    let dir = st.net.states_dir();
    let suffix = kept_suffix(path);
    let fresh = loop {
        let candidate = dir.join(format!(
            "document-{}{suffix}",
            st.net.rng.int(1024 * 1024 * 1023)
        ));
        if !candidate.exists() {
            break candidate;
        }
    };
    let done = if move_it {
        std::fs::rename(path, &fresh)
            .or_else(|_| std::fs::copy(path, &fresh).and_then(|_| std::fs::remove_file(path)))
    } else {
        std::fs::copy(path, &fresh).map(|_| ())
    };
    if let Err(e) = done {
        let _ = std::fs::remove_file(&fresh);
        return Err(format!("{} cannot be copied: {e}", path.display()));
    }
    // `set_perm ~a:() ~w:false`: nobody may write it any more
    if let Ok(m) = std::fs::metadata(&fresh) {
        use std::os::unix::fs::PermissionsExt;
        let mode = m.permissions().mode() & !0o222;
        let _ = std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(mode));
    }
    let name = fresh.file_name().unwrap_or_default().to_string_lossy();
    Ok((name.into_owned(), format))
}

/// `import_document` followed by the fields every exam document gets.
fn import(st: &mut State, path: &Path, move_it: bool, title: String, kind: &str) {
    let Ok((file, format)) = import_file(st, path, move_it) else {
        return;
    };
    let comment = format!("created on {}", crate::history::date_now());
    let rng = &mut st.net.rng;
    st.net.documents.add_row(
        None,
        vec![
            ("FileName", Item::Str(file)),
            ("Format", Item::Str(format.into())),
            ("Title", Item::Str(title)),
            ("Author", Item::Str("-".into())),
            ("Type", Item::Str(kind.into())),
            ("Comment", Item::Str(comment)),
        ],
        rng,
    );
}

/// `get_full_user_name`: the GECOS name of `$USER`, as `getent passwd` gives it.
fn full_user_name() -> Option<String> {
    let user = std::env::var("USER").ok()?;
    let (out, ok) = crate::uml::run(&format!(
        "getent passwd {} | cut -d: -f 5 | cut -d, -f 1",
        crate::uml::quote(&user)
    ));
    ok.then(|| out.trim_end_matches('\n').to_string())
}

/// `import_document` (the "Import a document" menu): a copy in the documents directory, a
/// row titled after the file, typed after its extension, signed by the user. Its id, or why
/// there is none.
pub fn import_user_document(st: &mut State, path: &Path) -> Result<String, String> {
    let (file, format) = import_file(st, path, false)?;
    let mut fields = vec![
        ("FileName", Item::Str(file)),
        ("Format", Item::Str(format.into())),
    ];
    if let Some(stem) = path.file_stem() {
        fields.push(("Title", Item::Str(stem.to_string_lossy().into_owned())));
    }
    if let Some(ext) = path.extension() {
        fields.push(("Type", Item::Str(ext.to_string_lossy().into_owned())));
    }
    if let Some(author) = full_user_name() {
        fields.push(("Author", Item::Str(author)));
    }
    let rng = &mut st.net.rng;
    Ok(st.net.documents.add_row(None, fields, rng))
}

/// A cell of the table changed by a person: only the columns that are theirs to write.
/// `false`: there is no such document, or no such column.
pub fn edit_document(st: &mut State, id: &str, column: &str, text: &str) -> bool {
    let documents = &mut st.net.documents;
    let theirs = documents.editable_headers().contains(&column);
    if !theirs || documents.find(id).is_none() {
        return false;
    }
    documents.set_field(id, column, Item::Str(text.to_string()));
    true
}

/// The file of a document row.
pub fn document_path(st: &State, id: &str) -> Option<PathBuf> {
    let file = st.net.documents.find(id)?.str("FileName");
    (!file.is_empty()).then(|| st.net.states_dir().join(file))
}

/// "Remove this document": the file, then the row.
pub fn remove_document(st: &mut State, id: &str) -> bool {
    if st.net.documents.find(id).is_none() {
        return false;
    }
    if let Some(p) = document_path(st, id) {
        let _ = std::fs::remove_file(p);
    }
    st.net.documents.remove_row(id)
}

/// `Terminal_recording.strip`: what `script(1)` recorded, without its escape sequences (CSI,
/// OSC and the two-character escapes); a lone CR becomes a newline, the CR of a CRLF goes.
/// Erasures are not applied: a line retyped by the student appears twice.
pub fn strip_terminal(s: &[u8]) -> Vec<u8> {
    let n = s.len();
    let mut b = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let c = s[i];
        if c == 0x1b && i + 1 < n {
            match s[i + 1] {
                b'[' => {
                    let mut j = i + 2;
                    while j < n && !(0x40..=0x7e).contains(&s[j]) {
                        j += 1;
                    }
                    i = if j < n { j + 1 } else { n };
                }
                b']' => {
                    let mut j = i + 2;
                    loop {
                        if j >= n {
                            break;
                        }
                        if s[j] == 0x07 {
                            j += 1;
                            break;
                        }
                        if s[j] == 0x1b && j + 1 < n && s[j + 1] == b'\\' {
                            j += 2;
                            break;
                        }
                        j += 1;
                    }
                    i = j;
                }
                _ => i += 2,
            }
        } else if c == b'\r' {
            if i + 1 < n && s[i + 1] == b'\n' {
                i += 1;
            } else {
                b.push(b'\n');
                i += 1;
            }
        } else {
            b.push(c);
            i += 1;
        }
    }
    b
}

/// `readable_copy_of`: the filtered copy beside the raw file, as `<name>.text`; the raw path
/// itself when the copy cannot be written (archiving an unreadable session beats nothing).
fn readable_copy_of(path: &Path) -> PathBuf {
    let dest = path.with_extension("text");
    match std::fs::read(path).and_then(|raw| std::fs::write(&dest, strip_terminal(&raw))) {
        Ok(()) => dest,
        Err(_) => path.to_path_buf(),
    }
}

/// `import_exam_documents`: the report, the history, the console and the terminal of a guest
/// which has just been stopped gracefully, in that order. A no-op outside exam mode.
pub fn import_exam_documents(st: &mut State, name: &str) {
    if !crate::config::options().exam {
        return;
    }
    let hostfs = st.net.hostfs_of(name);
    let wd = st.net.working_dir.clone();
    let report = hostfs.join("report.md");
    if guest_file(&report).is_some() {
        import(st, &report, false, format!("Report on {name}"), "Report");
    }
    let history = hostfs.join("bash_history.text");
    if guest_file(&history).is_some() {
        import(st, &history, false, format!("History of {name}"), "History");
    }
    let console = wd.join(format!("{name}-console.log"));
    if console.exists() {
        import(st, &console, false, format!("Console of {name}"), "Console");
    }
    let terminal = wd.join(format!("{name}-terminal.log"));
    if terminal.exists() {
        let readable = readable_copy_of(&terminal);
        import(
            st,
            &readable,
            true,
            format!("Terminal of {name}"),
            "Terminal",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_escapes_are_stripped() {
        let raw = b"\x1b[1;32muser@m1\x1b[0m:~$ ls\r\n\x1b]0;title\x07file\rprogress\x1b(B\n";
        assert_eq!(
            String::from_utf8(strip_terminal(raw)).unwrap(),
            // as the oracle: a two-character escape drops ESC and the next byte only, so the
            // `B` of `ESC ( B` (a charset designation) stays
            "user@m1:~$ ls\nfile\nprogressB\n"
        );
    }

    #[test]
    fn formats_and_suffixes_follow_the_oracle() {
        assert_eq!(file_to_format(Path::new("/h/report.md")), Some("text"));
        assert_eq!(file_to_format(Path::new("/w/m1-console.log")), Some("text"));
        assert_eq!(file_to_format(Path::new("/x/a.pdf")), Some("pdf"));
        assert_eq!(file_to_format(Path::new("/x/a.bin")), None);
        assert_eq!(kept_suffix(Path::new("/h/report.md")), ".md");
        assert_eq!(kept_suffix(Path::new("/h/Report.MD")), ".md");
        assert_eq!(kept_suffix(Path::new("/h/a.we ird")), "");
    }
}
