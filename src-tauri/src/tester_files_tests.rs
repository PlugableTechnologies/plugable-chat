//! The files testers download for Part D of docs/testing-guide.md, read by the app's own readers. If one of these fails,
//! a tester's "Fail" would be about the test, not the app.
use crate::actors::rag::file_processor::{extract_docx_text_content, extract_pdf_text_via_lopdf, is_rag_supported_file_type};
use crate::tabular_parser::{parse_tabular_file, TypedValue};
use std::path::PathBuf;

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(path)
}
fn file(name: &str) -> PathBuf {
    repo("test-data/tester-files").join(name)
}
fn answers() -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(file("answers.json")).unwrap()).unwrap()
}
fn guide_says(text: &str) {
    let guide = std::fs::read_to_string(repo("docs/testing-guide.md")).unwrap();
    assert!(guide.contains(text), "docs/testing-guide.md no longer says {text:?}");
}
fn number(v: &TypedValue) -> f64 {
    match v {
        TypedValue::Int(i) => *i as f64,
        TypedValue::Float(f) => *f,
        other => panic!("expected a number, the reader gave {other:?}"),
    }
}

#[test]
fn the_documents_hold_the_facts_the_guide_asks_for() {
    let pdf = extract_pdf_text_via_lopdf(&file("harbor-trail-plan.pdf")).unwrap();
    assert!(pdf.contains("June 21, 2027") && pdf.contains("$19,700"), "{pdf}");
    let word = extract_docx_text_content(&file("volunteer-handbook.docx")).unwrap();
    assert!(word.contains("pelican") && word.contains("blue shed"), "{word}");
    for text in ["June 21, 2027, and $19,700", "Expected: pelican.", "the blue shed the first time", "Tomas, and green"] {
        guide_says(text);
    }
    for note in ["meeting.md", "keys.txt", "race.txt"] {
        assert!(is_rag_supported_file_type(&file("club-notes").join(note)));
    }
    assert!(!is_rag_supported_file_type(&file("expenses.xlsx")), "the user guide says Excel files inside a folder are skipped");
}

#[test]
fn the_spreadsheets_add_up_to_the_answers_in_the_guide() {
    let expected = answers();
    let csv = parse_tabular_file(&file("ticket-sales.csv")).unwrap();
    let total: f64 = csv.rows.iter().map(|r| number(&r[3])).sum();
    let north: f64 = csv.rows.iter().filter(|r| matches!(&r[2], TypedValue::String(s) if s == "North")).map(|r| number(&r[3])).sum();
    assert_eq!((total, north), (expected["csv_total"].as_f64().unwrap(), expected["csv_by_region"]["North"].as_f64().unwrap()));
    assert_eq!((total, north), (1264.0, 444.0));
    guide_says("1,264 tickets. North sold the most, with 444.");

    let excel = parse_tabular_file(&file("expenses.xlsx")).unwrap();
    let spent: f64 = excel.rows.iter().map(|r| number(&r[2])).sum();
    assert!((spent - expected["xlsx_total"].as_f64().unwrap()).abs() < 0.001 && (spent - 1202.51).abs() < 0.001, "{spent}");
    guide_says("Expected: 1,202.51.");
}

#[test]
fn the_library_database_gives_the_answers_in_the_guide() {
    let db = rusqlite::Connection::open_with_flags(file("library.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM books"), 37);
    assert_eq!(count("SELECT count(*) FROM loans WHERE returned = 0"), 30);
    assert_eq!(count("SELECT count(*) FROM loans"), 90);
    for (shelf, n) in [("Fiction", 14), ("History", 10), ("Science", 8), ("Travel", 5)] {
        assert_eq!(count(&format!("SELECT count(*) FROM books WHERE shelf = '{shelf}'")), n);
    }
    guide_says("37 books, and 30 loans.");
    guide_says("Fiction 14, History 10, Science 8, Travel 5");
    guide_says("Expected: 90.");
}
