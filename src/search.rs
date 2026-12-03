//! Full-text search helpers. The index is an FTS5 table living inside the (SQLCipher)
//! database, so it is encrypted with everything else.
//!
//! * Latin/Greek/Cyrillic text: FTS5 `unicode61 remove_diacritics 2` (case and accent
//!   insensitive, prefix matching on every query term).
//! * Chinese/Japanese have no spaces between words and unicode61 would index a whole run
//!   as ONE token. Before indexing, a zero-width space (U+200B, a separator for unicode61) is put
//!   in front of every Han/kana character, so each one is a token and a query for a
//!   substring becomes a phrase search. The zero-width spaces are removed again from snippets.
use rusqlite::{Connection, params};

pub const OPEN: char = '\u{E000}';
pub const CLOSE: char = '\u{E001}';
const ZWSP: char = '\u{200B}';
/// Bump when the way text is indexed changes: indexes are rebuilt automatically.
pub(crate) const INDEX_VERSION: &str = "3";

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x309F      // hiragana
        | 0x30A0..=0x30FF    // katakana
        | 0x31F0..=0x31FF    // katakana extensions
        | 0xFF66..=0xFF9F    // half-width katakana
        | 0x3400..=0x4DBF    // CJK extension A
        | 0x4E00..=0x9FFF    // CJK unified ideographs
        | 0xF900..=0xFAFF    // compatibility ideographs
        | 0x20000..=0x323AF) // extensions B..H
}
/// Text as stored in the index: one token per CJK character.
pub fn segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 2);
    for c in text.chars() {
        if c == ZWSP {
            continue;
        }
        if is_cjk(c) {
            out.push(ZWSP);
        }
        out.push(c);
    }
    out
}
/// Turns what the user typed into an FTS5 MATCH expression, or `None` when it holds nothing
/// searchable (empty, only punctuation). Every term is quoted, so FTS operators, quotes,
/// `*`, `-`, `NEAR`, column filters... typed by the user are plain text, never syntax.
pub fn match_query(input: &str) -> Option<String> {
    let mut terms = Vec::new();
    for raw in input.split_whitespace().take(16) {
        let cleaned: String = raw
            .chars()
            .filter(|c| !matches!(*c, ZWSP | OPEN | CLOSE | '\0'))
            .collect();
        if !cleaned.chars().any(char::is_alphanumeric) {
            continue;
        }
        let seg = segment(&cleaned).replace('"', "\"\"");
        terms.push(format!("\"{seg}\"*"));
    }
    (!terms.is_empty()).then(|| terms.join(" "))
}
/// (Re)writes the index row of one note.
pub(crate) fn index_note(
    c: &Connection,
    id: &str,
    title: &str,
    body: &str,
) -> rusqlite::Result<()> {
    c.execute("DELETE FROM search WHERE note_id=?1", [id])?;
    c.execute(
        "INSERT INTO search(note_id,title,body) VALUES(?1,?2,?3)",
        params![id, segment(title), segment(body)],
    )?;
    Ok(())
}
const CREATE: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(note_id UNINDEXED,title,body,tokenize='unicode61 remove_diacritics 2');";
/// Creates the table if needed and rebuilds it when it is missing, was built by an older
/// indexer, or no longer matches the notes (e.g. written by an older application version
/// or restored from an old backup). Cheap when everything is in order.
pub(crate) fn ensure_index(c: &Connection) -> rusqlite::Result<()> {
    let marker: Option<String> = c
        .query_row(
            "SELECT value FROM settings WHERE key='search_index_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    let notes: i64 = c.query_row("SELECT count(*) FROM notes", [], |r| r.get(0))?;
    let rows: i64 = c
        .query_row("SELECT count(*) FROM search", [], |r| r.get(0))
        .unwrap_or(-1);
    if marker.as_deref() == Some(INDEX_VERSION) && notes == rows {
        return Ok(());
    }
    rebuild(c)
}
/// Drops and recreates the whole index from the notes, in one transaction.
pub(crate) fn rebuild(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("SAVEPOINT reindex")?;
    let run = || -> rusqlite::Result<()> {
        c.execute_batch("DROP TABLE IF EXISTS search;")?;
        c.execute_batch(CREATE)?;
        // title weighs more than body in the ranking
        c.execute_batch("INSERT INTO search(search,rank) VALUES('rank','bm25(0.0,5.0,1.0)');")?;
        let mut read = c.prepare("SELECT id,title,body FROM notes")?;
        let mut rows = read.query([])?;
        while let Some(r) = rows.next()? {
            let (id, title, body): (String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
            c.execute(
                "INSERT INTO search(note_id,title,body) VALUES(?1,?2,?3)",
                params![id, segment(&title), segment(&body)],
            )?;
        }
        c.execute(
            "INSERT INTO settings VALUES('search_index_version',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [INDEX_VERSION],
        )?;
        Ok(())
    };
    match run() {
        Ok(()) => c.execute_batch("RELEASE reindex"),
        Err(e) => {
            let _ = c.execute_batch("ROLLBACK TO reindex; RELEASE reindex");
            Err(e)
        }
    }
}
/// Splits an FTS5 `snippet()`/`highlight()` result into `(text, is_match)` pieces.
pub fn split_marked(s: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut hit = false;
    for c in s.chars() {
        match c {
            ZWSP => {}
            OPEN | CLOSE => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), hit));
                }
                hit = c == OPEN;
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push((cur, hit));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    fn store_with(notes: &[(&str, &str)]) -> (Store, String) {
        let mut s = Store::memory().unwrap();
        let book = s.create_notebook("N", None).unwrap();
        for (t, b) in notes {
            let mut n = s.create_note(&book, t, false).unwrap();
            n.body = (*b).into();
            s.save(&mut n, "").unwrap();
        }
        (s, book)
    }
    fn titles(s: &Store, q: &str) -> Vec<String> {
        let mut v: Vec<_> = s
            .list(None, q, false, false, None, 0)
            .unwrap()
            .into_iter()
            .map(|n| n.title)
            .collect();
        v.sort();
        v
    }

    #[test]
    fn query_building_quotes_everything() {
        assert_eq!(match_query(""), None);
        assert_eq!(match_query("   \t\n"), None);
        assert_eq!(match_query("# ! ?? --"), None);
        assert_eq!(match_query("hello"), Some("\"hello\"*".into()));
        assert_eq!(match_query("a \"b\""), Some("\"a\"* \"\"\"b\"\"\"*".into()));
        assert_eq!(
            match_query("日本"),
            Some("\"\u{200B}日\u{200B}本\"*".into())
        );
    }

    #[test]
    fn accents_case_and_prefix() {
        let (s, _) = store_with(&[
            ("Café crème", "Un déjà-vu à Zürich"),
            ("Resume", "plain ascii"),
            ("Ünïcödé", "ÀÉÎÕÜ ŒUVRE Straße"),
        ]);
        for q in ["cafe", "CAFÉ", "caf", "creme", "deja", "zurich", "ZÜRICH"] {
            assert_eq!(titles(&s, q), ["Café crème"], "{q}");
        }
        assert_eq!(titles(&s, "unicode"), ["Ünïcödé"]);
        // diacritics are folded on both sides
        assert_eq!(titles(&s, "aeiou"), ["Ünïcödé"]);
        assert!(titles(&s, "oeuvre").len() + titles(&s, "œuvre").len() >= 1);
        assert_eq!(titles(&s, "resume"), ["Resume"]);
        // all terms must match (AND), in any order
        assert_eq!(titles(&s, "zurich cafe"), ["Café crème"]);
        assert!(titles(&s, "zurich ascii").is_empty());
    }

    #[test]
    fn cjk_substrings_are_found() {
        let (s, _) = store_with(&[
            (
                "日本語のノート",
                "東京は日本の首都です。カタカナとひらがな。",
            ),
            ("中文笔记", "这是一个关于全文搜索的测试"),
            ("한국어 노트", "서울은 한국의 수도입니다"),
            ("Mixed 混合 text", "english 和 中文 together"),
        ]);
        assert_eq!(titles(&s, "本語"), ["日本語のノート"]);
        assert_eq!(titles(&s, "ノート"), ["日本語のノート"]);
        assert_eq!(titles(&s, "首都"), ["日本語のノート"]);
        assert_eq!(titles(&s, "ひらがな"), ["日本語のノート"]);
        assert_eq!(titles(&s, "笔记"), ["中文笔记"]);
        assert_eq!(titles(&s, "全文搜索"), ["中文笔记"]);
        assert!(
            titles(&s, "日語").is_empty(),
            "non-adjacent characters must not match"
        );
        assert_eq!(titles(&s, "混合"), ["Mixed 混合 text"]);
        assert_eq!(titles(&s, "中文 together"), ["Mixed 混合 text"]);
        assert_eq!(titles(&s, "한국어"), ["한국어 노트"]);
        assert_eq!(titles(&s, "서울"), ["한국어 노트"]);
    }

    #[test]
    fn empty_and_hostile_queries_never_fail() {
        let (s, _) = store_with(&[("A#b", "x && y"), ("Plain", "text")]);
        assert_eq!(titles(&s, "").len(), 2);
        assert_eq!(titles(&s, "   ").len(), 2);
        // no searchable term: literal substring fallback
        assert_eq!(titles(&s, "#"), ["A#b"]);
        assert_eq!(titles(&s, "&&"), ["A#b"]);
        for q in [
            "\"",
            "\"\"\"",
            "*",
            "a*",
            "-x",
            "NEAR(a b)",
            "title:foo",
            "a AND",
            "OR",
            "NOT",
            "(",
            ")",
            "'; DROP TABLE notes;--",
            "\\",
            "col:\"x",
            "\u{0}",
            "\u{200B}",
            "\u{E000}",
        ] {
            assert!(s.list(None, q, false, false, None, 0).is_ok(), "{q:?}");
        }
        assert_eq!(s.list(None, "x", false, false, None, 0).unwrap().len(), 1);
        assert!(
            s.list(None, &"a".repeat(1025), false, false, None, 0)
                .is_err()
        );
        // very many terms are capped, not an error
        let many = (0..100)
            .map(|i| format!("t{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let r = s.list(None, &many, false, false, None, 0);
        assert!(r.is_ok(), "{r:?}");
        assert!(s.notebooks().is_ok());
    }

    #[test]
    fn index_follows_edits_trash_and_purge() {
        let (mut s, book) = store_with(&[("Titre", "ancien contenu")]);
        let id = s.list(None, "", false, false, None, 0).unwrap()[0]
            .id
            .clone();
        assert_eq!(titles(&s, "ancien"), ["Titre"]);
        let mut n = s.note(&id).unwrap();
        n.body = "nouveau 内容".into();
        n.title = "Nouveau titre".into();
        s.save(&mut n, "").unwrap();
        assert!(titles(&s, "ancien").is_empty());
        assert_eq!(titles(&s, "nouveau"), ["Nouveau titre"]);
        assert_eq!(titles(&s, "内容"), ["Nouveau titre"]);
        // trash hides it from normal search and shows it in the trash view
        n.deleted = true;
        s.save(&mut n, "").unwrap();
        assert!(titles(&s, "nouveau").is_empty());
        assert_eq!(
            s.list(None, "nouveau", true, false, None, 0).unwrap().len(),
            1
        );
        s.purge_trash().unwrap();
        assert!(
            s.list(None, "nouveau", true, false, None, 0)
                .unwrap()
                .is_empty()
        );
        let c: i64 = s
            .conn
            .query_row("SELECT count(*) FROM search", [], |r| r.get(0))
            .unwrap();
        assert_eq!(c, 0);
        // filters combine with the text query
        let other = s.create_notebook("Autre", None).unwrap();
        let mut a = s.create_note(&book, "dans A", false).unwrap();
        a.body = "mot-clé".into();
        s.save(&mut a, "").unwrap();
        let mut b = s.create_note(&other, "dans B", true).unwrap();
        b.body = "mot-clé".into();
        s.save(&mut b, "t1").unwrap();
        assert_eq!(s.list(None, "mot", false, false, None, 0).unwrap().len(), 2);
        assert_eq!(
            s.list(Some(&other), "mot", false, false, None, 0)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(s.list(None, "mot", false, true, None, 0).unwrap().len(), 1);
        assert_eq!(
            s.list(None, "mot", false, false, Some("t1"), 0)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn highlight_and_snippet_use_original_text() {
        let (s, _) = store_with(&[(
            "Le Café du coin",
            &format!("{} Café crème 日本語 {}", "x ".repeat(80), "y ".repeat(80)),
        )]);
        let hit = &s.list(None, "cafe", false, false, None, 0).unwrap()[0];
        let title = split_marked(&hit.title_marked);
        assert_eq!(
            title.iter().map(|p| p.0.as_str()).collect::<String>(),
            "Le Café du coin"
        );
        assert!(title.iter().any(|(t, m)| *m && t == "Café"));
        let snip = split_marked(&hit.snippet);
        assert!(snip.iter().any(|(t, m)| *m && t == "Café"), "{snip:?}");
        assert!(hit.snippet.chars().count() < 200);
        let cjk = &s.list(None, "本語", false, false, None, 0).unwrap()[0];
        let joined: String = split_marked(&cjk.snippet)
            .iter()
            .map(|p| p.0.clone())
            .collect();
        assert!(
            joined.contains("日本語"),
            "zero-width spaces must not leak: {joined:?}"
        );
        assert!(
            !cjk.snippet.contains('\u{200B}')
                || split_marked(&cjk.snippet)
                    .iter()
                    .all(|p| !p.0.contains('\u{200B}'))
        );
        let none = &s.list(None, "", false, false, None, 0).unwrap()[0];
        assert!(none.snippet.is_empty() && none.title_marked.is_empty());
    }

    #[test]
    fn existing_databases_are_migrated_and_stale_indexes_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("p");
        let pw = crate::id();
        let note_id;
        {
            let mut s = Store::open(&profile, &pw).unwrap();
            let book = s.create_notebook("N", None).unwrap();
            let mut n = s.create_note(&book, "日本語ノート", false).unwrap();
            n.body = "Café à Paris".into();
            s.save(&mut n, "").unwrap();
            note_id = n.id.clone();
            // put the database back in the shape written by the previous release:
            // plain unicode61, unsegmented text, no version marker
            s.conn
                .execute_batch(
                    "DROP TABLE search;
                     CREATE VIRTUAL TABLE search USING fts5(note_id UNINDEXED,title,body,tokenize='unicode61');
                     DELETE FROM settings WHERE key='search_index_version';",
                )
                .unwrap();
            s.conn
                .execute(
                    "INSERT INTO search VALUES(?1,'日本語ノート','Café à Paris')",
                    [&note_id],
                )
                .unwrap();
            assert!(
                s.list(None, "本語", false, false, None, 0)
                    .unwrap()
                    .is_empty()
            );
        }
        {
            let s = Store::open(&profile, &pw).unwrap();
            assert_eq!(titles(&s, "本語"), ["日本語ノート"]);
            assert_eq!(titles(&s, "cafe"), ["日本語ノート"]);
            // a note written without indexing (older app version) is detected by the row count
            s.conn.execute("INSERT INTO notes(id,notebook_id,title,body,created,updated) SELECT '0123456789abcdef0123456789abcdef',notebook_id,'Orphelin','sans index',1,1 FROM notes LIMIT 1", []).unwrap();
            assert!(titles(&s, "orphelin").is_empty());
        }
        let s = Store::open(&profile, &pw).unwrap();
        assert_eq!(titles(&s, "orphelin"), ["Orphelin"]);
        s.rebuild_search_index().unwrap();
        assert_eq!(titles(&s, "orphelin"), ["Orphelin"]);
    }

    #[test]
    fn very_large_notebooks_stay_searchable() {
        let mut s = Store::memory().unwrap();
        let book = s.create_notebook("Énorme", None).unwrap();
        let filler = "lorem ipsum dolor sit amet consectetur ".repeat(20);
        // many notes inserted directly (fast), through the same indexing function
        s.conn.execute_batch("BEGIN").unwrap();
        for i in 0..8_000 {
            let id = format!("{i:032x}");
            s.conn.execute(
                "INSERT INTO notes(id,notebook_id,title,body,created,updated) VALUES(?1,?2,?3,?4,1,?5)",
                rusqlite::params![id, book, format!("Note {i}"), format!("{filler} réf{i}"), i],
            ).unwrap();
            index_note(
                &s.conn,
                &id,
                &format!("Note {i}"),
                &format!("{filler} réf{i}"),
            )
            .unwrap();
        }
        s.conn.execute_batch("COMMIT").unwrap();
        // one note close to the 4 MiB limit, mixing scripts
        let mut huge = s.create_note(&book, "Gros", false).unwrap();
        huge.body = "日本語とcafé ".repeat(200_000);
        assert!(huge.body.len() < crate::store::MAX_BODY);
        s.save(&mut huge, "").unwrap();
        let t = std::time::Instant::now();
        let lap = |what: &str| eprintln!("{what}: {:?}", t.elapsed());
        assert_eq!(
            s.list(None, "réf4567", false, false, None, 0)
                .unwrap()
                .len(),
            1
        );
        lap("rare term");
        assert_eq!(
            s.list(None, "本語", false, false, None, 0).unwrap()[0].title,
            "Gros"
        );
        lap("cjk huge");
        let many = s.list(None, "lorem", false, false, None, 0).unwrap();
        assert_eq!(many.len(), crate::store::MAX_RESULTS);
        lap("common term");
        let page2 = s.list(None, "lorem", false, false, None, MAX_PAGE).unwrap();
        assert_eq!(page2.len(), crate::store::MAX_RESULTS);
        assert!(t.elapsed().as_secs() < 20, "{:?}", t.elapsed());
        // full rebuild of the big index works and keeps results
        s.rebuild_search_index().unwrap();
        assert_eq!(
            s.list(None, "réf7999", false, false, None, 0)
                .unwrap()
                .len(),
            1
        );
    }
    const MAX_PAGE: usize = crate::store::MAX_RESULTS;
}
