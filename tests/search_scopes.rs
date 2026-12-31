//! End-to-end: the scopes of `lab search` beyond `notes`: the reference
//! registry and its paper cards, extracted texts, files, sessions and the
//! board, and the stale derivatives that search ignores.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn lab(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lab"))
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run lab")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn write(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn search(dir: &Path, args: &[&str]) -> String {
    let o = lab(dir, &[&["search"], args].concat());
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    stdout(&o)
}

fn json(dir: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&search(dir, &[&["--json"], args].concat())).expect("one JSON object")
}

fn hits(report: &Value) -> &Vec<Value> {
    report["hits"].as_array().unwrap()
}

/// The registry keys of the hits, best first.
fn keys(report: &Value) -> Vec<&str> {
    hits(report)
        .iter()
        .map(|h| h["key"].as_str().unwrap_or("-"))
        .collect()
}

const CONFIG: &str = r#"[project]
name = "demo"

[lab.archive]
links = ["docs/**/*.md"]
"#;

/// 260 words of filler, one word per line, with `marker` in its middle.
fn body(marker: &str) -> String {
    let mut lines: Vec<String> = (0..130).map(|i| format!("filler{i}")).collect();
    lines.push(marker.to_string());
    lines.extend((130..260).map(|i| format!("filler{i}")));
    lines.join("\n") + "\n"
}

/// A registry of five entries, two extracted texts and one structure file.
fn project(d: &Path) {
    write(d, "research.toml", CONFIG);
    write(d, "docs/notes.md", "# Notes\n\nNothing about papers.\n");
    write(
        d,
        "catalogue.md",
        "# Catalogue\n\n- 12: hierarchical retrieval over long filings\n",
    );
    let text16 = format!(
        "Quantum Annealing Paper\n# Method\nThe quantum annealing sche-\nduling works well.\n{}# References\nzebrafish et al. 2020\n",
        body("middle")
    );
    let n = text16.lines().count();
    write(d, "sources/texts/16.txt", &text16);
    write(
        d,
        "sources/texts/16.txt.structure.json",
        &serde_json::json!({
            "schema": "rf.paper-structure/1",
            "text": {"sha256": sha(&text16)},
            "sections": [
                {"kind": "front", "heading": null, "first_line": 1, "last_line": 1},
                {"kind": "body", "heading": "Method", "first_line": 2, "last_line": n - 2},
                {"kind": "references", "heading": "References", "first_line": n - 1, "last_line": n},
            ],
        })
        .to_string(),
    );
    write(d, "sources/texts/hirec.txt", "Hierarchical filings text\n");
    write(
        d,
        "sources/texts/15.txt",
        "plain extraction words: kangaroo\n",
    );
    write(
        d,
        "sources/texts/15.md",
        "# Docling\n\nstructured extraction words: wallaby\n",
    );
    let entries = [
        serde_json::json!({"key": "12", "title": "Hierarchical Retrieval for Financial Filings",
            "authors": ["Alice Okonkwo", "Bo Chen"], "year": 2024, "venue": "ACL", "depth": "read",
            "abstract": "We retrieve over annual reports.",
            "texts": [{"path": "sources/texts/hirec.txt"}],
            "source": {"path": "catalogue.md", "line": 3}}),
        serde_json::json!({"key": 13, "title": "中文金融问答", "authors": ["王伟"], "year": 2023}),
        serde_json::json!({"key": "14", "title": "Hierarchical Retrieval (preprint)",
            "authors": ["Alice Okonkwo"], "duplicate_of": "12"}),
        serde_json::json!({"key": "15", "title": "Marsupial Text Extraction", "authors": null,
            "ids": {"arxiv": "2401.01234v2", "doi": "https://doi.org/10.1000/XYZ.9"},
            "texts": [{"path": "sources/texts/15.txt", "extraction": "plain"},
                      {"path": "sources/texts/15.md", "extraction": "docling"}]}),
        serde_json::json!({"key": "16", "title": "Quantum Annealing Paper", "authors": ["Q. Lee"],
            "texts": [{"path": "sources/texts/16.txt", "extraction": "plain"}]}),
        // Not marked a duplicate, but it shares the text of 16.
        serde_json::json!({"key": "17", "title": "Quantum Annealing, journal version",
            "texts": [{"path": "sources/texts/16.txt", "extraction": "plain"}]}),
    ];
    let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
    write(d, "references.jsonl", &(lines.join("\n") + "\n"));
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    project(dir.path());
    dir
}

#[test]
fn refs_finds_an_entry_by_title_words_surname_cjk_author_and_ids() {
    let dir = fixture();
    let d = dir.path();
    let report = json(d, &["--in", "refs", "hierarchical", "filings"]);
    assert_eq!(keys(&report)[0], "12");
    let hit = &hits(&report)[0];
    assert_eq!(hit["scope"], "refs");
    assert_eq!(hit["anchor"], "ref:12");
    assert_eq!(hit["info"]["first_author"], "Alice Okonkwo");
    assert_eq!(hit["info"]["year"], "2024");
    // The surname alone, and a two-character CJK name.
    assert_eq!(keys(&json(d, &["--in", "refs", "Okonkwo"]))[0], "12");
    assert_eq!(keys(&json(d, &["--in", "refs", "王伟"]))[0], "13");
    // The name of a local text file is the project's short name of the paper.
    assert_eq!(keys(&json(d, &["--in", "refs", "HiREC"]))[0], "12");
    // The abstract and the catalogue line are indexed.
    assert_eq!(keys(&json(d, &["--in", "refs", "annual reports"]))[0], "12");
    assert_eq!(keys(&json(d, &["--in", "refs", "long filings"]))[0], "12");
    // Exact lookups: the key alone, arXiv id without version, DOI without its URL.
    for q in ["ref:15", "15", "2401.01234", "10.1000/xyz.9"] {
        assert_eq!(keys(&json(d, &["--in", "refs", q]))[0], "15", "{q}");
    }
    // Text output names key, year, first author, title, depth and local text.
    let text = search(d, &["--in", "refs", "Okonkwo"]);
    assert!(
        text.contains(
            "ref:12 · 2024 · Alice Okonkwo · Hierarchical Retrieval for Financial Filings · read"
        ),
        "{text}"
    );
}

#[test]
fn a_duplicate_entry_resolves_to_its_target() {
    let dir = fixture();
    let report = json(dir.path(), &["--in", "refs", "preprint"]);
    assert_eq!(keys(&report), ["12"]);
    assert_eq!(hits(&report)[0]["heading"], "duplicate ref:14");
}

#[test]
fn refs_looks_up_catalogue_line_when_source_omits_line() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(d, "research.toml", CONFIG);
    let md = "\
# References

## Reference 1

[1] Ann Lee. **Alpha Retrieval**. quasarflux.

## Reference 2

[2] Bo Chen. **Beta Verification**. zephyrkite.
";
    write(d, "references.md", md);
    let entries = [
        serde_json::json!({
            "schema": "rf.reference/1",
            "key": "1",
            "title": "Alpha Retrieval",
            "authors": ["Ann Lee"],
            "year": 2025,
            "source": {"path": "references.md"},
        }),
        serde_json::json!({
            "schema": "rf.reference/1",
            "key": "2",
            "title": "Beta Verification",
            "authors": ["Bo Chen"],
            "year": 2025,
            "source": {"path": "references.md"},
        }),
    ];
    let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
    write(d, "references.jsonl", &(lines.join("\n") + "\n"));

    let report = json(d, &["--in", "refs", "zephyrkite"]);
    assert_eq!(keys(&report), ["2"]);
    assert_eq!(hits(&report)[0]["start"], 9);
    assert_eq!(hits(&report)[0]["end"], 9);

    // Adding a paragraph to Reference 1 shifts Reference 2 in references.md
    // without touching references.jsonl; lab search refs tracks the new line.
    let shifted = md.replace(
        "quasarflux.",
        "quasarflux.\n\nAdded line one.\nAdded line two.",
    );
    write(d, "references.md", &shifted);
    let report2 = json(d, &["--in", "refs", "zephyrkite"]);
    assert_eq!(keys(&report2), ["2"]);
    assert_eq!(hits(&report2)[0]["start"], 12);
    assert_eq!(hits(&report2)[0]["end"], 12);
}

#[test]
fn texts_hit_with_line_range_and_key_and_leave_out_the_references() {
    let dir = fixture();
    let d = dir.path();
    // The hyphen at a line end joins `sche-` and `duling` for matching.
    let report = json(d, &["--in", "texts", "\"quantum annealing scheduling\""]);
    let hit = &hits(&report)[0];
    assert_eq!(hit["key"], "16");
    assert_eq!(hit["scope"], "texts");
    assert_eq!(hit["path"], "sources/texts/16.txt");
    assert_eq!(hit["heading"], "Method");
    assert_eq!(hit["start"], 2);
    assert_eq!(hit["info"]["structure"], "used");
    // A text that two entries share is indexed once, for the first entry.
    assert!(hits(&report).iter().all(|h| h["key"] == "16"), "{report}");
    let text = search(d, &["--in", "texts", "annealing", "scheduling"]);
    assert!(text.contains("sources/texts/16.txt#L2-"), "{text}");
    assert!(text.contains("ref:16"), "{text}");
    // The references section is not indexed.
    assert_eq!(json(d, &["--in", "texts", "zebrafish"])["state"], "zero");
    // The structured extraction is preferred over the plain one, and the left-out
    // plain text is named in a notice on stderr and in JSON `info`.
    let o = lab(d, &["search", "--json", "--in", "texts", "wallaby"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("sources/texts/15.txt"),
        "expected left-out text notice on stderr: {}",
        stderr(&o)
    );
    let report: Value = serde_json::from_str(&stdout(&o)).unwrap();
    assert_eq!(report["state"], "hits");
    assert_eq!(keys(&report), ["15"]);
    assert!(
        report["info"].to_string().contains("sources/texts/15.txt"),
        "{report}"
    );
    assert_eq!(json(d, &["--in", "texts", "kangaroo"])["state"], "zero");
    // Since 0.19.0 texts are searched by default.
    let plain = json(d, &["quantum", "annealing"]);
    assert!(
        hits(&plain).iter().any(|h| h["scope"] == "texts"),
        "{plain}"
    );
}

#[test]
fn multi_part_entry_indexes_every_part_text_and_names_left_out_alternates() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let lab_bin = env!("CARGO_BIN_EXE_lab");
    write(
        d,
        "research.toml",
        &format!(
            r#"[project]
name = "demo"

[lab.archive]
links = ["docs/**/*.md"]

[[lab.checks]]
name = "archive"
run = [{lab_bin:?}, "archive", "check", "--format", "jsonl"]
version = []
"#
        ),
    );
    write(d, "docs/notes.md", "# Notes\n\nEmpty.\n");

    // 1. Entry with three part texts distinguished by `origin` (like Kanripo 卷 files).
    write(
        d,
        "sources/texts/kr_000.txt",
        "欽定四庫全書提要\n范家相撰\n",
    );
    write(d, "sources/texts/kr_003.txt", "國風關雎\n栁州府知府\n");
    write(
        d,
        "sources/texts/kr_036.txt",
        "劉向傳\n前後三十餘年年七十二卒\n",
    );

    // 2. Entry with three part texts sharing one origin, distinguished by `part`.
    write(d, "sources/texts/split.raw.txt", "raw passage: alpharaw\n");
    write(
        d,
        "sources/texts/split.main.txt",
        "main passage: betamain\n",
    );
    write(d, "sources/texts/split.note.txt", "commentary: gammanote\n");

    // 3. Entry with [plain, layout] sharing one origin: only layout is indexed
    //    (no duplicate hits for shared words), and plain is named in notices.
    write(
        d,
        "sources/texts/paper.plain.txt",
        "quollshared quollplainonly\n",
    );
    write(
        d,
        "sources/texts/paper.layout.txt",
        "quollshared quolllayoutonly\n",
    );

    // 4. Entry with two OCR runs (same origin, no extraction): only the first
    //    is indexed (no duplicate hits), and the second is named in notices.
    write(
        d,
        "sources/texts/ocr.first.txt",
        "numbatshared numbatfirstonly\n",
    );
    write(
        d,
        "sources/texts/ocr.second.txt",
        "numbatshared numbatsecondonly\n",
    );

    let entries = [
        serde_json::json!({
            "key": "kr2a0007",
            "title": "前漢書",
            "texts": [
                {"path": "sources/texts/kr_000.txt", "origin": "https://example.org/KR2a0007_000.txt"},
                {"path": "sources/texts/kr_003.txt", "origin": "https://example.org/KR2a0007_003.txt"},
                {"path": "sources/texts/kr_036.txt", "origin": "https://example.org/KR2a0007_036.txt"},
            ]
        }),
        serde_json::json!({
            "key": "split-ed",
            "title": "Split Edition",
            "texts": [
                {"path": "sources/texts/split.raw.txt", "origin": "https://example.org/split.txt", "part": "raw"},
                {"path": "sources/texts/split.main.txt", "origin": "https://example.org/split.txt", "part": "main"},
                {"path": "sources/texts/split.note.txt", "origin": "https://example.org/split.txt", "part": "note"},
            ]
        }),
        serde_json::json!({
            "key": "layout-paper",
            "title": "Layout Paper",
            "texts": [
                {"path": "sources/texts/paper.plain.txt", "extraction": "plain", "origin": "https://example.org/paper.pdf"},
                {"path": "sources/texts/paper.layout.txt", "extraction": "layout", "origin": "https://example.org/paper.pdf"},
            ]
        }),
        serde_json::json!({
            "key": "ocr-paper",
            "title": "OCR Paper",
            "texts": [
                {"path": "sources/texts/ocr.first.txt", "origin": "https://example.org/ocr.pdf"},
                {"path": "sources/texts/ocr.second.txt", "origin": "https://example.org/ocr.pdf"},
            ]
        }),
    ];
    let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
    write(d, "references.jsonl", &(lines.join("\n") + "\n"));

    // All three origin-separated part texts are searchable with their own anchors.
    for (q, expected_path) in [
        ("范家相", "sources/texts/kr_000.txt"),
        ("栁州府知府", "sources/texts/kr_003.txt"),
        ("七十二卒", "sources/texts/kr_036.txt"),
    ] {
        let report = json(d, &["--in", "texts", q]);
        assert_eq!(report["state"], "hits", "{q}: {report}");
        assert_eq!(hits(&report).len(), 1, "{q}: {report}");
        let hit = &hits(&report)[0];
        assert_eq!(hit["key"], "kr2a0007");
        assert_eq!(hit["path"], expected_path);
        assert!(
            hit["anchor"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{expected_path}#L")),
            "{hit}"
        );
    }

    // All three `part`-separated texts sharing an origin are searchable too.
    for (q, expected_path, expected_part) in [
        ("alpharaw", "sources/texts/split.raw.txt", "raw"),
        ("betamain", "sources/texts/split.main.txt", "main"),
        ("gammanote", "sources/texts/split.note.txt", "note"),
    ] {
        let report = json(d, &["--in", "texts", q]);
        assert_eq!(report["state"], "hits", "{q}: {report}");
        let hit = &hits(&report)[0];
        assert_eq!(hit["key"], "split-ed");
        assert_eq!(hit["path"], expected_path);
        assert_eq!(hit["info"]["part"], expected_part);
    }

    // `refs` records all indexed part texts on multi-part entries.
    let ref_report = json(d, &["--in", "refs", "ref:kr2a0007"]);
    assert_eq!(
        hits(&ref_report)[0]["info"]["texts"],
        serde_json::json!([
            "sources/texts/kr_000.txt",
            "sources/texts/kr_003.txt",
            "sources/texts/kr_036.txt"
        ])
    );

    // [plain, layout] gives ONE set of passages (layout only), no duplicates.
    let layout_hits = json(d, &["--in", "texts", "quollshared"]);
    assert_eq!(hits(&layout_hits).len(), 1, "{layout_hits}");
    assert_eq!(
        hits(&layout_hits)[0]["path"],
        "sources/texts/paper.layout.txt"
    );
    assert_eq!(
        json(d, &["--in", "texts", "quollplainonly"])["state"],
        "zero"
    );

    // Two OCR runs give ONE set of passages (first only), no duplicates.
    let ocr_hits = json(d, &["--in", "texts", "numbatshared"]);
    assert_eq!(hits(&ocr_hits).len(), 1, "{ocr_hits}");
    assert_eq!(hits(&ocr_hits)[0]["path"], "sources/texts/ocr.first.txt");
    assert_eq!(
        json(d, &["--in", "texts", "numbatsecondonly"])["state"],
        "zero"
    );

    // `lab search` names both left-out texts in stderr and JSON `info`.
    let o = lab(d, &["search", "--json", "--in", "texts", "七十二卒"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains("sources/texts/paper.plain.txt"), "{err}");
    assert!(err.contains("sources/texts/ocr.second.txt"), "{err}");
    let report: Value = serde_json::from_str(&stdout(&o)).unwrap();
    let info = report["info"].to_string();
    assert!(info.contains("sources/texts/paper.plain.txt"), "{info}");
    assert!(info.contains("sources/texts/ocr.second.txt"), "{info}");

    // `lab archive check` reports each left-out text as an `unindexed-text` info finding.
    let arch = lab(d, &["archive", "check"]);
    assert_eq!(arch.status.code(), Some(0), "{}", stderr(&arch));
    let arch_out = stdout(&arch);
    assert!(arch_out.contains("unindexed-text"), "{arch_out}");
    assert!(
        arch_out.contains("sources/texts/paper.plain.txt"),
        "{arch_out}"
    );
    assert!(
        arch_out.contains("sources/texts/ocr.second.txt"),
        "{arch_out}"
    );

    // `lab check` names the left-out texts in a notice and exits 0.
    let chk = lab(d, &["check"]);
    assert_eq!(chk.status.code(), Some(0), "{}", stderr(&chk));
    let chk_out = stdout(&chk);
    assert!(
        chk_out.contains("sources/texts/paper.plain.txt"),
        "{chk_out}"
    );
    assert!(
        chk_out.contains("sources/texts/ocr.second.txt"),
        "{chk_out}"
    );
}

#[test]
fn a_paper_text_under_the_notes_globs_is_a_unit_of_texts_only() {
    let dir = fixture();
    let d = dir.path();
    write(
        d,
        "research.toml",
        &format!("{CONFIG}\n[lab.search]\nnotes = [\"docs/**/*.md\", \"sources/**/*.md\"]\n"),
    );
    write(d, "sources/reading.md", "# Reading\n\nwallaby habitats\n");
    // A text the registry lists is not also a note; another Markdown file there is.
    let notes = json(d, &["--in", "notes", "wallaby"]);
    let paths: Vec<&str> = hits(&notes)
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["sources/reading.md"], "{notes}");
    assert_eq!(keys(&json(d, &["--in", "texts", "wallaby"])), ["15"]);
    let both = json(d, &["--in", "notes,texts", "structured", "wallaby"]);
    assert!(
        hits(&both)
            .iter()
            .all(|h| h["scope"] != "notes" || h["path"] != "sources/texts/15.md"),
        "{both}"
    );
    // A path in another form names the same file, and a text that `texts`
    // does not prefer is no note either.
    write(d, "sources/texts/18.md", "# Docling\n\nnumbat burrows\n");
    write(d, "sources/texts/18-alt.md", "numbat burrows, quokka\n");
    let entry = serde_json::json!({"key": "18", "title": "Numbat Paper",
        "texts": [{"path": "./sources/texts/18.md", "extraction": "docling"},
                  {"path": "sources//texts/18-alt.md", "extraction": "plain"}]});
    let registry = std::fs::read_to_string(d.join("references.jsonl")).unwrap();
    write(d, "references.jsonl", &format!("{registry}{entry}\n"));
    assert_eq!(json(d, &["--in", "notes", "numbat"])["state"], "zero");
    assert_eq!(keys(&json(d, &["--in", "texts", "numbat"])), ["18"]);
    assert_eq!(json(d, &["--in", "texts", "quokka"])["state"], "zero");
    // Once the registry no longer lists the file, a refresh makes it a note.
    let registry = std::fs::read_to_string(d.join("references.jsonl")).unwrap();
    let kept: Vec<&str> = registry
        .lines()
        .filter(|l| !l.contains("\"key\":\"15\""))
        .collect();
    assert_eq!(kept.len() + 1, registry.lines().count());
    write(d, "references.jsonl", &(kept.join("\n") + "\n"));
    let notes = json(d, &["--in", "notes", "wallaby"]);
    assert!(
        hits(&notes)
            .iter()
            .any(|h| h["path"] == "sources/texts/15.md"),
        "{notes}"
    );
    // A registry that cannot be read leaves the texts in `notes` and says so.
    std::fs::write(d.join("references.jsonl"), b"\xff\xfe not text\n").unwrap();
    let o = lab(d, &["search", "--json", "--in", "notes", "numbat"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("the paper texts are not left out of notes"),
        "{}",
        stderr(&o)
    );
    let report: Value = serde_json::from_str(&stdout(&o)).unwrap();
    assert!(
        hits(&report)
            .iter()
            .any(|h| h["path"] == "sources/texts/18.md"),
        "{report}"
    );
}

#[test]
fn a_stale_structure_file_and_a_stale_card_are_ignored_and_reported() {
    let dir = fixture();
    let d = dir.path();
    let text15 = std::fs::read_to_string(d.join("sources/texts/15.md")).unwrap();
    let card = |sha: &str| {
        serde_json::json!({
            "schema": "rf.paper-card/1", "key": "15", "model": "m",
            "text": {"path": "sources/texts/15.md", "sha256": sha},
            "items": [{"field": "dataset", "value": "platypus corpus",
                       "quote": "structured extraction words", "lines": [3, 3]}],
        })
        .to_string()
    };
    write(d, "sources/cards/15.json", &card(&sha(&text15)));
    let report = json(d, &["--in", "refs", "platypus"]);
    assert_eq!(report["state"], "hits");
    assert_eq!(hits(&report)[0]["key"], "15");
    assert_eq!(hits(&report)[0]["start"], 3);

    // The texts change under their derivatives.
    write(
        d,
        "sources/texts/15.md",
        &format!("{text15}more platypus\n"),
    );
    let text16 = std::fs::read_to_string(d.join("sources/texts/16.txt")).unwrap();
    write(d, "sources/texts/16.txt", &format!("{text16}appendix\n"));

    let o = lab(
        d,
        &["search", "--json", "--in", "refs", "platypus", "corpus"],
    );
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(stderr(&o).contains("stale derivative"), "{}", stderr(&o));
    let report: Value = serde_json::from_str(&stdout(&o)).unwrap();
    assert!(
        hits(&report)
            .iter()
            .all(|h| h["path"] != "sources/cards/15.json"),
        "{report}"
    );
    let notice = report["partial"].to_string();
    assert!(notice.contains("stale derivative"), "{notice}");

    // A stale structure file's sections are found again in the changed text:
    // the references section stays out, and a passage keeps its heading.
    let report = json(d, &["--in", "texts", "zebrafish"]);
    assert_eq!(report["state"], "zero", "{report}");
    let report = json(d, &["--in", "texts", "middle"]);
    assert_eq!(report["state"], "partial", "{report}");
    assert_eq!(hits(&report)[0]["info"]["structure"], "stale");
    assert_eq!(hits(&report)[0]["heading"], "Method", "{report}");

    let check = lab(d, &["archive", "check"]);
    let out = stdout(&check) + &stderr(&check);
    assert!(out.contains("stale-derivative"), "{out}");
    assert!(out.contains("sources/cards/15.json"), "{out}");
    assert!(out.contains("sources/texts/16.txt.structure.json"), "{out}");

    // The gate, without `[[lab.checks]]`, reports them too.
    let done = lab(d, &["archive", "done"]);
    let out = stdout(&done) + &stderr(&done);
    assert!(out.contains("No [[lab.checks]]"), "{out}");
    assert!(out.contains("sources/cards/15.json"), "{out}");
}

#[test]
fn several_scopes_and_all_are_searched_and_the_rest_are_named() {
    let dir = fixture();
    let d = dir.path();
    let report = json(d, &["--in", "refs,texts", "quantum"]);
    let scopes: Vec<&str> = hits(&report)
        .iter()
        .map(|h| h["scope"].as_str().unwrap())
        .collect();
    assert!(
        scopes.contains(&"refs") && scopes.contains(&"texts"),
        "{scopes:?}"
    );
    assert_eq!(report["scopes"], serde_json::json!(["refs", "texts"]));
    let text = search(d, &["--in", "notes", "--in", "refs", "zzqq"]);
    assert!(text.contains("Searched: notes, refs"), "{text}");
    assert!(
        text.contains("Not searched: texts, files, sessions, board"),
        "{text}"
    );
}

#[test]
fn files_are_found_by_path_words_and_name_their_parent_record() {
    let dir = fixture();
    let d = dir.path();
    write(
        d,
        "research.toml",
        &format!("{CONFIG}\n[lab.search]\nfiles = [\"runs/**\"]\n")
            .replace("links = [", "links = [\"runs/**/*.md\", "),
    );
    write(
        d,
        "runs/r7/README.md",
        "---\nid: R7\ntitle: Run seven\n---\n# Run seven\n",
    );
    write(d, "runs/r7/wombat_scores.csv", "a,b\n1,2\n");
    // A text of the registry is a source of `files` and of `texts`.
    write(d, "runs/r7/16.txt", "copy");
    write(
        d,
        "references.jsonl",
        &format!(
            "{}{}\n",
            std::fs::read_to_string(d.join("references.jsonl")).unwrap(),
            serde_json::json!({"key": "18", "title": "Run text",
                "texts": [{"path": "runs/r7/16.txt", "extraction": "plain"}]})
        ),
    );
    let all = json(d, &["--in", "all", "r7", "copy"]);
    let scopes: Vec<&str> = hits(&all)
        .iter()
        .map(|h| h["scope"].as_str().unwrap())
        .collect();
    assert!(
        scopes.contains(&"files") && scopes.contains(&"texts"),
        "{all}"
    );
    let report = json(d, &["--in", "files", "wombat", "scores"]);
    let hit = &hits(&report)[0];
    assert_eq!(hit["scope"], "files");
    assert_eq!(hit["path"], "runs/r7/wombat_scores.csv");
    assert!(hit.to_string().contains("R7"), "{hit}");

    // A record note added later to a file's directory is its parent at once.
    write(d, "runs/r8/numbat.csv", "a\n1\n");
    let hit = hits(&json(d, &["--in", "files", "numbat"]))[0].clone();
    assert_eq!(hit["info"]["parent"], Value::Null, "{hit}");
    write(d, "runs/r8/README.md", "---\nid: R8\n---\n# Run eight\n");
    let hit = hits(&json(d, &["--in", "files", "numbat"]))[0].clone();
    assert_eq!(hit["info"]["parent"], "R8", "{hit}");
}

#[test]
fn a_registry_entry_or_text_is_reindexed_when_what_it_shows_changes() {
    let dir = fixture();
    let d = dir.path();
    // An entry whose text is not extracted yet, then is.
    write(
        d,
        "references.jsonl",
        &format!(
            "{}{}\n",
            std::fs::read_to_string(d.join("references.jsonl")).unwrap(),
            serde_json::json!({"key": "19", "title": "Echidna Survey",
                "texts": [{"path": "sources/texts/19.txt"}]})
        ),
    );
    let hit = hits(&json(d, &["--in", "refs", "echidna"]))[0].clone();
    assert_eq!(hit["info"]["text"], Value::Null, "{hit}");
    write(d, "sources/texts/19.txt", "Echidna Survey\n");
    let hit = hits(&json(d, &["--in", "refs", "echidna"]))[0].clone();
    assert_eq!(hit["info"]["text"], "sources/texts/19.txt", "{hit}");

    // A structure file rewritten for the same text: its new sections are used.
    let hit = hits(&json(d, &["--in", "texts", "annealing", "scheduling"]))[0].clone();
    assert_eq!(hit["heading"], "Method");
    let path = d.join("sources/texts/16.txt.structure.json");
    let renamed = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"Method\"", "\"Approach\"");
    write(d, "sources/texts/16.txt.structure.json", &renamed);
    let hit = hits(&json(d, &["--in", "texts", "annealing", "scheduling"]))[0].clone();
    assert_eq!(hit["heading"], "Approach");
}

#[test]
fn sessions_index_what_the_person_typed() {
    let dir = fixture();
    let d = dir.path();
    let transcript = d.join("t/one.jsonl");
    write(
        d,
        "t/one.jsonl",
        &[
            r#"{"type":"user","message":{"role":"user","content":"please compare the echidna baselines"}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"numbat"}]}}"#,
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"meta quoll"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"This session is being continued from a previous conversation. Summary: platypus"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"Act as the reader for platypus cards."}}"#,
            r#"{"type":"user","message":{"role":"user","content":"Act as the writer for platypus notes."}}"#,
            r#"{"type":"user","message":{"role":"user","content":"yes platypus"}}"#,
        ]
        .join("\n"),
    );
    let main = serde_json::json!({"source": "claude", "id": "s1", "role": "main", "title": "Baselines",
        "start": "2026-10-01T10:00:00Z",
        "transcript": {"path": transcript.to_string_lossy(), "status": "present"}});
    let sub = serde_json::json!({"source": "claude", "id": "s2", "role": "subagent",
        "transcript": {"path": transcript.to_string_lossy(), "status": "present"}});
    // The main session twice, as after two scans that both appended it.
    write(
        d,
        ".research/sessions.jsonl",
        &format!("{main}\n{sub}\n{main}\n"),
    );
    write(
        d,
        "research.toml",
        &CONFIG.replace(
            "[lab.archive]",
            "[lab]\nagent_sessions = \".research/sessions.jsonl\"\n\n[lab.archive]",
        ),
    );
    let report = json(d, &["--in", "sessions", "echidna"]);
    let hit = &hits(&report)[0];
    assert_eq!(hit["scope"], "sessions");
    assert_eq!(hit["record"]["class"], "chat");
    assert_eq!(hits(&report).len(), 1);
    assert!(
        hit["anchor"].as_str().unwrap().ends_with("one.jsonl#L1"),
        "{hit}"
    );
    for word in ["numbat", "quoll", "platypus"] {
        assert_eq!(
            json(d, &["--in", "sessions", word])["state"],
            "zero",
            "{word}"
        );
    }
    let out = stdout(&lab(d, &["search", "--in", "sessions", "--rebuild"]));
    assert!(
        out.contains("Session messages left out by rule: brief 2, compaction 1, short 1."),
        "{out}"
    );
    let out = stdout(&lab(d, &["search", "--in", "refs", "--rebuild"]));
    assert!(!out.contains("left out"), "{out}");
}

#[test]
fn sessions_index_antigravity_orca_t3_and_turn_items_without_boilerplate() {
    let dir = fixture();
    let d = dir.path();

    // 1. Orca transcript under a path containing spaces (plain Antigravity USER_INPUT).
    let orca_dir = d.join(
        "Library/Application Support/orca/agy-sessions/h1/brain/conv-orca/.system_generated/logs",
    );
    let orca_path = orca_dir.join("transcript.jsonl");
    write(
        d,
        "Library/Application Support/orca/agy-sessions/h1/brain/conv-orca/.system_generated/logs/transcript.jsonl",
        &[
            serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\nAudit the cassowary Orca retrieval benchmarks.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-26T12:00:00+09:00.\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection`.\n</USER_SETTINGS_CHANGE>"
            })
            .to_string(),
            serde_json::json!({
                "step_index": 1,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "content": "The following is a <SYSTEM_MESSAGE> cassowary system note"
            })
            .to_string(),
            serde_json::json!({
                "step_index": 2,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\nok thanks\n</USER_REQUEST>"
            })
            .to_string(),
        ]
        .join("\n"),
    );

    // 2. T3 Antigravity transcript with truncated <t3_code_instructions> + sibling transcript_full.jsonl.
    let t3_dir = d.join("t3/brain/conv-t3/.system_generated/logs");
    let t3_path = t3_dir.join("transcript.jsonl");
    write(
        d,
        "t3/brain/conv-t3/.system_generated/logs/transcript.jsonl",
        &[
            serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\n<t3_code_instructions>\n## T3 Code interaction mode: Default (t3boilerplatemarker)...",
                "truncated_fields": ["content"]
            })
            .to_string(),
            serde_json::json!({
                "step_index": 1,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\n<t3_code_instructions>\n## T3 Code...",
                "truncated_fields": ["content"]
            })
            .to_string(),
        ]
        .join("\n"),
    );
    write(
        d,
        "t3/brain/conv-t3/.system_generated/logs/transcript_full.jsonl",
        &[
            serde_json::json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\n<t3_code_instructions>\n## T3 Code interaction mode: Default (t3boilerplatemarker)\n</t3_code_instructions>\n\n<user_request>\nExplain why bandicoot restatement recall improved.\n</user_request><runtime_info>In case you're asked: you are running in T3 Code (runtimetagmarker).</runtime_info>\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nlocal time\n</ADDITIONAL_METADATA>"
            })
            .to_string(),
            serde_json::json!({
                "step_index": 1,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\n<t3_code_instructions>\n## T3 Code interaction mode: Default\n</t3_code_instructions>\n\n<user_request>\n[T3 Code: scheduled task \"sched-1\" sent this prompt, not the user typing in this chat.]\n\nWeekly recheck for scheduledpromptmarker.\n</user_request>\n</USER_REQUEST>"
            })
            .to_string(),
        ]
        .join("\n"),
    );

    // 3. Rotated Antigravity session in T3 statev2.sqlite (`status = "turn-items"`).
    let db_path = d.join("statev2.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_turn_items (
                turn_item_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER NOT NULL,
                type TEXT NOT NULL,
                status TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
            );",
        )
        .unwrap();
        for (id, tid, ord, kind, payload) in [
            (
                "ti-1",
                "thread-rotated-1",
                1,
                "user_message",
                serde_json::json!({"createdBy": "user", "text": "Investigate the kakapo citation graph."}),
            ),
            (
                "ti-2",
                "thread-rotated-1",
                2,
                "assistant_message",
                serde_json::json!({"text": "assistantreplymarker"}),
            ),
            (
                "ti-3",
                "thread-rotated-1",
                3,
                "user_message",
                serde_json::json!({"createdBy": "user", "idleCompaction": {"reason": "idle"}, "text": "compactednotemarker"}),
            ),
        ] {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_turn_items \
                 (turn_item_id, thread_id, ordinal, type, status, updated_at, payload_json) \
                 VALUES (?1, ?2, ?3, ?4, 'completed', '2026-12-01T00:00:00Z', ?5)",
                rusqlite::params![id, tid, ord, kind, payload.to_string()],
            )
            .unwrap();
        }
    }

    let sessions = [
        serde_json::json!({
            "source": "antigravity",
            "id": "conv-orca",
            "role": "main",
            "client": "orca",
            "title": "Orca review",
            "start": "2026-12-26T12:00:00Z",
            "transcript": {"path": orca_path.to_string_lossy(), "status": "present"}
        }),
        serde_json::json!({
            "source": "antigravity",
            "id": "conv-t3",
            "role": "main",
            "client": "antigravity-acp",
            "title": "T3 restatement",
            "start": "2026-12-20T10:00:00Z",
            "transcript": {"path": t3_path.to_string_lossy(), "status": "present"}
        }),
        serde_json::json!({
            "source": "antigravity",
            "id": "conv-rotated",
            "role": "main",
            "client": "antigravity-acp",
            "t3_thread_id": "thread-rotated-1",
            "title": "Rotated thread",
            "start": "2026-12-01T09:00:00Z",
            "transcript": {"path": db_path.to_string_lossy(), "status": "turn-items"}
        }),
        serde_json::json!({
            "source": "antigravity",
            "id": "conv-sub",
            "role": "subagent",
            "t3_thread_id": "thread-rotated-1",
            "transcript": {"path": db_path.to_string_lossy(), "status": "turn-items"}
        }),
    ];
    write(
        d,
        ".research/sessions.jsonl",
        &(sessions
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"),
    );
    write(
        d,
        "research.toml",
        &CONFIG.replace(
            "[lab.archive]",
            "[lab]\nagent_sessions = \".research/sessions.jsonl\"\n\n[lab.archive]",
        ),
    );

    // Default scopes stay on request only (DR044): sessions are NOT searched without `--in sessions`.
    assert_eq!(json(d, &["cassowary"])["state"], "zero");
    assert_eq!(json(d, &["bandicoot"])["state"], "zero");
    assert_eq!(json(d, &["kakapo"])["state"], "zero");

    // Orca transcript (path with spaces) hits cleanly.
    let orca_report = json(d, &["--in", "sessions", "cassowary"]);
    let orca_hit = &hits(&orca_report)[0];
    assert_eq!(orca_hit["scope"], "sessions");
    assert_eq!(orca_hit["path"], "session:antigravity:conv-orca");
    assert!(
        orca_hit["anchor"]
            .as_str()
            .unwrap()
            .ends_with("transcript.jsonl#L1"),
        "{orca_hit}"
    );

    // T3 truncated transcript falls back to transcript_full.jsonl and strips wrappers.
    let t3_report = json(d, &["--in", "sessions", "bandicoot"]);
    let t3_hit = &hits(&t3_report)[0];
    assert_eq!(t3_hit["path"], "session:antigravity:conv-t3");
    assert!(
        t3_hit["anchor"]
            .as_str()
            .unwrap()
            .ends_with("transcript.jsonl#L1"),
        "{t3_hit}"
    );

    // Rotated turn-items session hits from statev2.sqlite with thread-scoped anchor.
    let rot_report = json(d, &["--in", "sessions", "kakapo"]);
    let rot_hit = &hits(&rot_report)[0];
    assert_eq!(rot_hit["path"], "session:antigravity:conv-rotated");
    assert!(
        rot_hit["anchor"]
            .as_str()
            .unwrap()
            .ends_with("statev2.sqlite::thread:thread-rotated-1#L1"),
        "{rot_hit}"
    );

    // Boilerplate, runtime_info, scheduled tasks, assistant replies, and compaction never index.
    for leak in [
        "t3boilerplatemarker",
        "runtimetagmarker",
        "scheduledpromptmarker",
        "assistantreplymarker",
        "compactednotemarker",
    ] {
        assert_eq!(
            json(d, &["--in", "sessions", leak])["state"],
            "zero",
            "{leak} leaked into sessions index"
        );
    }

    // Per-rule left-out counts are reported on `--rebuild`.
    let out = stdout(&lab(d, &["search", "--in", "sessions", "--rebuild"]));
    assert!(
        out.contains("Session messages left out by rule: brief 1, compaction 1, short 1."),
        "{out}"
    );
}

#[test]
fn cards_without_a_registry_are_searched_and_their_faults_reported() {
    let dir = fixture();
    let d = dir.path();
    std::fs::remove_file(d.join("references.jsonl")).unwrap();
    let text15 = std::fs::read_to_string(d.join("sources/texts/15.md")).unwrap();
    write(
        d,
        "sources/cards/15.json",
        &serde_json::json!({
            "schema": "rf.paper-card/1", "key": "15", "model": "m",
            "text": {"path": "sources/texts/15.md", "sha256": sha(&text15)},
            "items": [{"field": "dataset", "value": "platypus corpus",
                       "quote": "structured extraction words", "lines": [3, 3]}],
        })
        .to_string(),
    );
    write(d, "sources/cards/bad.json", "not json");
    let report = json(d, &["--in", "refs", "platypus"]);
    assert_eq!(hits(&report)[0]["key"], "15", "{report}");
    let notice = report["partial"].to_string();
    assert!(notice.contains("sources/cards/bad.json"), "{report}");

    // A card whose text changed is ignored and reported.
    write(d, "sources/texts/15.md", &format!("{text15}more\n"));
    let report = json(d, &["--in", "refs", "platypus"]);
    assert!(
        hits(&report)
            .iter()
            .all(|h| h["path"] != "sources/cards/15.json"),
        "{report}"
    );
    assert!(
        report["partial"].to_string().contains("stale derivative"),
        "{report}"
    );
}

#[test]
fn a_decimal_number_matches_without_trailing_zeros() {
    let dir = fixture();
    let d = dir.path();
    write(
        d,
        "docs/result.md",
        "# Result\n\nAccuracy was 47.0% on the pilot, with an F1 of 0.50.\n",
    );
    let report = json(d, &["--in", "notes", "47%"]);
    assert_eq!(hits(&report)[0]["path"], "docs/result.md");
    let report = json(d, &["--in", "notes", "0.50"]);
    assert_eq!(hits(&report)[0]["path"], "docs/result.md");
}

/// A project with an edition in traditional characters, in lines that end
/// inside sentences as Kanripo writes them, and a study in simplified ones.
fn chinese(d: &Path) {
    write(d, "research.toml", CONFIG);
    // 60 lines of 16 characters, then the line end inside the sentence.
    let filler = "天地玄黄宇宙洪荒日月盈昃辰宿列張¶\n".repeat(60);
    let edition = format!(
        "{filler}子曰學而時習之不亦説乎有朋自逺方来不亦¶\n樂乎人不知而不愠不亦君子乎¶\n{filler}"
    );
    write(d, "sources/texts/lunyu.txt", &edition);
    let entries = [
        serde_json::json!({"key": "lunyu", "title": "論語集解", "authors": ["何晏"],
            "texts": [{"path": "sources/texts/lunyu.txt"}]}),
        serde_json::json!({"key": "chen", "title": "“学而时习之”与《论语》的开端",
            "authors": ["陈赟"], "year": 2012}),
    ];
    let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
    write(d, "references.jsonl", &(lines.join("\n") + "\n"));
}

#[test]
fn chinese_is_found_in_either_script_and_across_a_line_end() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    chinese(d);
    // Either script finds both the traditional edition and the simplified study.
    for query in ["论语", "論語"] {
        let report = json(d, &["--in", "refs", query]);
        let mut found = keys(&report);
        found.sort_unstable();
        assert_eq!(found, ["chen", "lunyu"], "{query}");
    }
    for query in ["学而时习之", "學而時習之"] {
        let report = json(d, &["--in", "texts", query]);
        assert_eq!(keys(&report), ["lunyu"], "{query}");
        // The snippet shows the text as the edition writes it.
        let snippet = hits(&report)[0]["snippet"].as_str().unwrap();
        assert!(snippet.contains("學而時習之"), "{snippet}");
    }
    // The phrase runs over `¶` and the line end.
    let report = json(d, &["--in", "texts", "有朋自逺方来不亦樂乎"]);
    assert_eq!(keys(&report), ["lunyu"]);
    assert_eq!(report["unknown"], serde_json::json!([]));
    let text = search(d, &["--in", "texts", "有朋自逺方来不亦樂乎"]);
    assert!(!text.contains("Not in the index"), "{text}");
    // A text without sections is cut into passages: the hit names the lines
    // around the sentence, not the 122 lines of the file.
    let hit = &hits(&report)[0];
    let (start, end) = (hit["start"].as_u64().unwrap(), hit["end"].as_u64().unwrap());
    assert!(start <= 61 && 62 <= end, "{hit}");
    assert!(end - start < 30, "{hit}");
    // Characters that are not next to each other are not a phrase.
    assert_eq!(json(d, &["--in", "texts", "习时而学"])["state"], "zero");
    // A word of one character and one of two are found as before.
    assert_eq!(keys(&json(d, &["--in", "texts", "愠"])), ["lunyu"]);
    assert_eq!(keys(&json(d, &["--in", "texts", "君子"])), ["lunyu"]);
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(
            [
                &["-c", "user.name=t", "-c", "user.email=t@example.com"],
                args,
            ]
            .concat(),
        )
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {}", stderr(&out));
}

#[test]
fn a_linked_worktree_reads_ignored_texts_from_the_main_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let (main, linked) = (dir.path().join("main"), dir.path().join("linked"));
    project(&main);
    write(&main, ".gitignore", "sources/\n.research/\n");
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "fixture"]);
    git(&main, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    assert!(!linked.join("sources").exists());
    let report = json(
        &linked,
        &["--in", "texts", "\"quantum annealing scheduling\""],
    );
    let hit = &hits(&report)[0];
    assert_eq!(hit["key"], "16");
    assert_eq!(hit["path"], "sources/texts/16.txt");
    assert_eq!(hit["info"]["structure"], "used");
    // lab says on stderr that the texts come from the main checkout; the
    // main checkout, which has them, says nothing.
    let said = "paper text(s), which git ignores; reading them from the main checkout";
    let o = lab(&linked, &["search", "--rebuild", "--in", "texts"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("lab: this linked git worktree lacks ")
            && stderr(&o).matches(said).count() == 1,
        "{}",
        stderr(&o)
    );
    // A query says it once too.
    let o = lab(&linked, &["search", "--in", "texts", "annealing"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert_eq!(stderr(&o).matches(said).count(), 1, "{}", stderr(&o));
    let o = lab(&main, &["search", "--rebuild", "--in", "texts"]);
    assert!(!stderr(&o).contains(said), "{}", stderr(&o));
}

/// A linked worktree whose ignored `sources` is a symbolic link to the main
/// checkout's folder: git refuses each path below the link, so lab asks it
/// about the link instead (research-factory-675).
#[cfg(unix)]
#[test]
fn a_linked_worktree_searches_texts_below_a_linked_ignored_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (main, linked) = (dir.path().join("main"), dir.path().join("linked"));
    project(&main);
    // No trailing slash: git matches a pattern with one only to a directory,
    // and the link is not one.
    write(&main, ".gitignore", "/sources\n.research/\n");
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "fixture"]);
    git(&main, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    std::os::unix::fs::symlink(main.join("sources"), linked.join("sources")).unwrap();
    let o = lab(&linked, &["search", "--rebuild", "--in", "texts"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(
        !stderr(&o).contains("beyond a symbolic link"),
        "{}",
        stderr(&o)
    );
    let report = json(
        &linked,
        &["--in", "texts", "\"quantum annealing scheduling\""],
    );
    let hit = &hits(&report)[0];
    assert_eq!(hit["key"], "16");
    assert_eq!(hit["path"], "sources/texts/16.txt");
}

/// The config with `board_export` in `[lab.archive]` and, when given, in
/// `[lab.search]`.
fn board_config(archive: &str, search: Option<&str>) -> String {
    let config = CONFIG.replace(
        "[lab.archive]\n",
        &format!("[lab.archive]\nmodel = 2\nboard_export = {archive}\n"),
    );
    match search {
        Some(export) => format!("{config}\n[lab.search]\nboard_export = {export}\n"),
        None => config,
    }
}

fn board_tasks(d: &Path, title: &str) {
    write(
        d,
        "board.json",
        &serde_json::json!({"tasks": [{"id": "rf-9", "title": title,
            "body": "Run it twice.", "notes": [{"kind": "decision", "text": "Use the bilby split",
            "at": "2026-10-02"}]}, {"id": "rf-9", "title": title}]})
        .to_string(),
    );
}

/// Waits until no board refresh holds the lock; false after 30 seconds.
fn refresh_ended(d: &Path) -> bool {
    let path = d.join(".research/lab/search/board.lock");
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(30) {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path);
        if let Ok(f) = file
            && f.try_lock().is_ok()
        {
            let _ = f.unlock();
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

/// Makes the cached board export 20 minutes old.
fn age_cache(d: &Path) {
    std::fs::File::options()
        .write(true)
        .open(d.join(".research/lab/search/board.json"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(20 * 60))
        .unwrap();
}

fn runs(d: &Path) -> usize {
    std::fs::read_to_string(d.join("runs.log"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// On drop, lets a slow fake export finish and waits for its refresh, so no
/// detached refresh outlives the test, also when it fails.
struct Release<'a>(&'a Path);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        let _ = std::fs::write(self.0.join("go"), "");
        refresh_ended(self.0);
    }
}

#[test]
fn the_board_is_searched_through_its_cached_export_and_without_one_is_partial() {
    let dir = fixture();
    let d = dir.path();
    let _release = Release(d);
    board_tasks(d, "Measure the bandicoot set");
    write(
        d,
        "research.toml",
        &board_config(r#"["cat", "board.json"]"#, None),
    );

    // No cache: the scope is partial, and a refresh starts.
    let report = json(d, &["--in", "board", "bandicoot"]);
    assert!(hits(&report).is_empty(), "{report}");
    let notice = report["partial"].to_string();
    assert!(
        notice.contains("no board export is cached yet; a refresh started"),
        "{report}"
    );
    assert!(refresh_ended(d));
    assert!(d.join(".research/lab/search/board.json").exists());

    // The refresh's cache answers the next query in full.
    let report = json(d, &["--in", "board", "bandicoot"]);
    assert_eq!(report["state"], "hits", "{report}");
    assert_eq!(hits(&report)[0]["anchor"], "board:rf-9");
    assert_eq!(hits(&report)[0]["record"]["class"], "chat");
    let note = json(d, &["--in", "board", "bilby"]);
    assert_eq!(hits(&note)[0]["anchor"], "board:rf-9#note-1");

    let out = search(d, &["--refresh-board"]);
    assert!(
        out.starts_with("Board export cached: 2 task(s) in "),
        "{out}"
    );

    // An empty command is a config error.
    write(
        d,
        "research.toml",
        &board_config(r#"["cat", "board.json"]"#, Some("[]")),
    );
    let o = lab(d, &["search", "--in", "board", "bandicoot"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stderr(&o).contains("[lab.search] board_export needs a program"),
        "{}",
        stderr(&o)
    );

    // No board command at all is partial as well, not an error.
    write(d, "research.toml", CONFIG);
    let report = json(d, &["--in", "board", "bandicoot"]);
    assert!(
        report["partial"]
            .to_string()
            .contains("no board export command"),
        "{report}"
    );
}

#[test]
fn a_stale_cache_answers_at_once_and_starts_one_refresh() {
    let dir = fixture();
    let d = dir.path();
    let _release = Release(d);
    board_tasks(d, "Measure the bandicoot set");
    // An export that takes 14 seconds unless `go` exists.
    let export = r#"["sh", "-c", "echo run >> runs.log; i=0; while [ $i -lt 140 ] && [ ! -f go ]; do sleep 0.1; i=$((i+1)); done; cat board.json"]"#;
    write(d, "research.toml", &board_config(export, None));
    write(d, "go", "");
    search(d, &["--refresh-board"]);
    assert_eq!(runs(d), 1);
    std::fs::remove_file(d.join("go")).unwrap();

    // A warm query with a fresh cache never runs the export.
    json(d, &["--in", "notes,board", "bandicoot"]);
    let start = std::time::Instant::now();
    let report = json(d, &["--in", "notes,board", "bandicoot"]);
    let warm = start.elapsed();
    assert_eq!(report["state"], "hits", "{report}");
    // Measured under 1 s on a release build; the bound here only shows that
    // the query does not wait for the 14-second export, also on a slow runner.
    assert!(warm.as_secs_f64() < 5.0, "a warm query took {warm:?}");
    assert_eq!(runs(d), 1);

    // A stale cache answers from the old copy at once and starts a refresh.
    board_tasks(d, "Measure the wombat set");
    age_cache(d);
    let start = std::time::Instant::now();
    let report = json(d, &["--in", "board", "bandicoot"]);
    let stale = start.elapsed();
    assert!(stale.as_secs_f64() < 5.0, "a stale query took {stale:?}");
    assert_eq!(report["state"], "partial", "{report}");
    assert_eq!(hits(&report)[0]["anchor"], "board:rf-9");
    let notice = report["partial"].to_string();
    assert!(
        notice.contains("the board export is 20 min old"),
        "{report}"
    );
    assert!(notice.contains("a refresh started"), "{report}");
    // A second query finds that refresh running and starts none.
    let report = json(d, &["--in", "board", "bandicoot"]);
    assert!(
        report["partial"]
            .to_string()
            .contains("a refresh is running"),
        "{report}"
    );

    write(d, "go", "");
    assert!(refresh_ended(d));
    assert_eq!(runs(d), 2, "one refresh for both queries");
    let report = json(d, &["--in", "board", "wombat"]);
    assert_eq!(report["state"], "hits", "{report}");
    assert_eq!(hits(&report)[0]["anchor"], "board:rf-9");
}

#[test]
fn a_failed_refresh_keeps_the_old_cache_and_says_why() {
    let dir = fixture();
    let d = dir.path();
    let _release = Release(d);
    board_tasks(d, "Measure the bandicoot set");
    let export = r#"["sh", "-c", "test -f fail && { echo boom >&2; exit 3; }; cat board.json"]"#;
    write(d, "research.toml", &board_config(export, None));
    search(d, &["--refresh-board"]);

    write(d, "fail", "");
    let o = lab(d, &["search", "--refresh-board"]);
    assert_eq!(o.status.code(), Some(2));
    let err = stderr(&o);
    assert!(
        err.contains("the board export failed: `sh` failed"),
        "{err}"
    );
    assert!(err.contains("the cached copy from"), "{err}");
    assert!(err.contains("boom"), "the export's own error shows: {err}");
    // With --json the failure is an `rf.search/1` error report.
    let o = lab(d, &["search", "--json", "--refresh-board", "bandicoot"]);
    assert_eq!(o.status.code(), Some(2));
    let report: Value = serde_json::from_str(&stdout(&o)).expect("one JSON object");
    assert_eq!(report["state"], "error");
    assert!(
        report["error"]
            .to_string()
            .contains("the board export failed"),
        "{report}"
    );
    let report = json(d, &["--in", "board", "bandicoot"]);
    assert_eq!(report["state"], "hits", "{report}");

    // A detached refresh that fails leaves the stale copy and its reason.
    age_cache(d);
    json(d, &["--in", "board", "bandicoot"]);
    assert!(refresh_ended(d));
    let report = json(d, &["--in", "board", "bandicoot"]);
    assert_eq!(hits(&report)[0]["anchor"], "board:rf-9");
    let notice = report["partial"].to_string();
    assert!(notice.contains("the last refresh failed "), "{report}");
    assert!(notice.contains(" s ago: `sh` failed"), "{report}");
    // A refresh that just failed is not retried at once.
    assert!(
        notice.contains("the next refresh starts after 1 min"),
        "{report}"
    );
    assert!(refresh_ended(d));

    std::fs::remove_file(d.join("fail")).unwrap();
    search(d, &["--refresh-board"]);
    let report = json(d, &["--in", "board", "bandicoot"]);
    assert_eq!(report["state"], "hits", "{report}");
}

#[test]
fn the_search_board_export_comes_before_the_archive_one() {
    let dir = fixture();
    let d = dir.path();
    let _release = Release(d);
    board_tasks(d, "Measure the bandicoot set");
    write(
        d,
        "old.json",
        &serde_json::json!([{"id": "rf-1", "title": "Count the quoll set"}]).to_string(),
    );
    write(
        d,
        "research.toml",
        &board_config(r#"["cat", "old.json"]"#, Some(r#"["cat", "board.json"]"#)),
    );
    search(d, &["--refresh-board"]);
    let report = json(d, &["--in", "board", "bandicoot"]);
    assert_eq!(hits(&report)[0]["anchor"], "board:rf-9");
    let report = json(d, &["--in", "board", "quoll"]);
    assert!(hits(&report).is_empty(), "{report}");

    // A cache of another command is no cache.
    write(
        d,
        "research.toml",
        &board_config(r#"["cat", "old.json"]"#, None),
    );
    let report = json(d, &["--in", "board", "quoll"]);
    assert!(
        report["partial"]
            .to_string()
            .contains("no board export is cached yet"),
        "{report}"
    );
    assert!(refresh_ended(d));
    let report = json(d, &["--in", "board", "quoll"]);
    assert_eq!(hits(&report)[0]["anchor"], "board:rf-1");
}

/// research-factory-355: each phrasing scales its scores by the lowest and
/// highest of its own candidates, and those are the candidates of every
/// searched scope. A board task that tops one phrasing lowers the share of
/// the notes in it, so two notes swap although the task ranks below both.
/// BM25 takes its statistics from the whole index, whatever `--in` searches.
#[test]
fn a_searched_scope_sets_the_scale_of_the_others_and_the_index_its_statistics() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(
        d,
        "research.toml",
        &board_config(r#"["cat", "board.json"]"#, None),
    );
    write(d, "docs/a.md", "# A\n\nAlpha alpha alpha. Beta once.\n");
    write(d, "docs/b.md", "# B\n\nAlpha once. Beta beta beta beta.\n");
    write(
        d,
        "docs/c.md",
        "# C\n\nAlpha and beta in a long sentence with many other words to make it weak.\n",
    );
    for i in 0..30 {
        write(
            d,
            &format!("docs/f{i}.md"),
            &format!("# F{i}\n\nGamma {i}.\n"),
        );
    }
    write(
        d,
        "board.json",
        r#"{"tasks": [{"id": "rf-1", "title": "Alpha alpha alpha alpha",
            "body": "Alpha alpha alpha alpha alpha alpha."}]}"#,
    );
    let ranked = |scopes: &str| -> Vec<(String, f64)> {
        let report = json(
            d,
            &["--explain", "--in", scopes, "alpha epsilon", "beta epsilon"],
        );
        hits(&report)
            .iter()
            .map(|h| {
                let anchor = h["anchor"].as_str().unwrap();
                (anchor.to_string(), h["explain"]["bm25"].as_f64().unwrap())
            })
            .collect()
    };
    let anchors = |r: &[(String, f64)]| r.iter().map(|h| h.0.clone()).collect::<Vec<_>>();
    let bm25 = |r: &[(String, f64)], anchor: &str| r.iter().find(|h| h.0 == anchor).unwrap().1;

    let alone = ranked("notes");
    assert_eq!(
        anchors(&alone),
        ["docs/a.md#L1-L3", "docs/b.md#L1-L3", "docs/c.md#L1-L3"]
    );
    search(d, &["--refresh-board"]);
    let with_board = ranked("notes,board");
    assert_eq!(
        anchors(&with_board),
        [
            "docs/b.md#L1-L3",
            "docs/a.md#L1-L3",
            "board:rf-1",
            "docs/c.md#L1-L3"
        ]
    );
    // Without the board in the answer the order comes back, but the index
    // now holds the task, so the notes' BM25 scores are not the first ones.
    let after = ranked("notes");
    assert_eq!(anchors(&after), anchors(&alone));
    assert_ne!(
        bm25(&after, "docs/a.md#L1-L3"),
        bm25(&alone, "docs/a.md#L1-L3")
    );
    assert_eq!(
        bm25(&after, "docs/a.md#L1-L3"),
        bm25(&with_board, "docs/a.md#L1-L3")
    );
}

#[test]
fn texts_scope_returns_more_than_100_passages_and_counts_more_within_scope() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(d, "research.toml", CONFIG);
    // Notes also match `匈奴`, so `--in texts` must not count them in `more`.
    for i in 0..5 {
        write(
            d,
            &format!("docs/n{i}.md"),
            &format!("# 筆記 {i}\n\n此處亦言匈奴事 {i}。\n"),
        );
    }
    let mut entries = Vec::new();
    for i in 0..125 {
        let rel = format!("sources/texts/kr{i:03}.txt");
        write(d, &rel, &format!("卷{i}：匈奴入塞第{i}條。\n"));
        entries.push(
            serde_json::json!({
                "key": format!("kr{i:03}"),
                "title": format!("史記卷{i}"),
                "texts": [{"path": rel, "extraction": "plain"}]
            })
            .to_string(),
        );
    }
    write(d, "references.jsonl", &(entries.join("\n") + "\n"));
    // Index `notes` first so `index.db` holds both scopes and `--in texts`
    // must filter `notes` out of both hits and `more`.
    assert_eq!(hits(&json(d, &["--in", "notes", "匈奴"])).len(), 5);

    let shown = |text: &str| text.lines().filter(|l| l.contains("#L")).count();
    for (limit, expected_hits, expected_more) in [
        ("50", 50, 75),
        ("100", 100, 25),
        ("101", 101, 24),
        ("1000", 125, 0),
    ] {
        let report = json(d, &["--in", "texts", "--limit", limit, "匈奴"]);
        assert_eq!(report["state"], "hits", "limit {limit}");
        assert_eq!(hits(&report).len(), expected_hits, "limit {limit}");
        assert_eq!(report["more"], expected_more, "limit {limit}");
        assert!(
            hits(&report).iter().all(|h| h["scope"] == "texts"),
            "limit {limit}"
        );

        let text = search(d, &["--in", "texts", "--limit", limit, "匈奴"]);
        assert_eq!(shown(&text), expected_hits, "text limit {limit}");
        if expected_more > 0 {
            assert!(
                text.contains(&format!(
                    "{expected_more} more hit(s): add a word, or pass --limit 125."
                )),
                "text limit {limit}: {text}"
            );
        } else {
            assert!(!text.contains("more hit(s)"), "text limit {limit}: {text}");
        }
    }
}
