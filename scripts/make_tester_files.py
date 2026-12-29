#!/usr/bin/env python3
"""Make the files used by Part D of docs/testing-guide.md, plus answers.json, from made-up data.

    python scripts/make_tester_files.py --out test-data/tester-files

Every answer in the guide is computed here and checked by the app's own readers (src-tauri/src/tester_files_tests.rs),
so a tester's Fail is about the app and never about the test. Needs openpyxl, python-docx and reportlab.
"""
import argparse
import csv
import json
import random
import sqlite3
import zipfile
from datetime import date, datetime, timedelta
from pathlib import Path

import docx
import openpyxl
from reportlab.lib.pagesizes import letter
from reportlab.pdfgen import canvas

STAMP = (2026, 1, 1, 0, 0, 0)


def pdf(path):
    pages = [
        ("Harbor Trail plan", ["This plan covers the Harbor Trail, a walking path beside the bay.", "The trail is 6.4 miles long and has 11 benches.", "Maria Okafor manages the project."]),
        ("Budget", ["The approved budget is $48,250.", "The largest item is gravel, at $19,700.", "Signs cost $3,150."]),
        ("Schedule", ["Work starts on March 9, 2027.", "The opening day is June 21, 2027.", "Rain delays are handled by the site crew in Tacoma."]),
    ]
    c = canvas.Canvas(str(path), pagesize=letter, invariant=1)
    for title, lines in pages:
        c.setFont("Helvetica-Bold", 20); c.drawString(72, 700, title)
        c.setFont("Helvetica", 12)
        for i, line in enumerate(lines):
            c.drawString(72, 665 - 22 * i, line)
        c.showPage()
    c.save()


def word(path):
    d = docx.Document()
    d.core_properties.created = d.core_properties.modified = datetime(*STAMP)
    d.add_heading("Volunteer handbook", 1)
    d.add_paragraph("New volunteers meet at the blue shed at 8:15 in the morning.")
    d.add_heading("Safety", 2)
    d.add_paragraph("The emergency word is pelican. If you hear it, stop work and walk to the car park.")
    d.save(path)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", type=Path, required=True)
    out = ap.parse_args().out
    notes = out / "club-notes"
    notes.mkdir(parents=True, exist_ok=True)
    rng = random.Random(27)
    answers = {}

    pdf(out / "harbor-trail-plan.pdf")
    word(out / "volunteer-handbook.docx")

    regions = ["North", "South", "East", "West"]
    rows = [[f"T-{1000 + i}", (date(2026, 1, 5) + timedelta(days=3 * i)).isoformat(), rng.choice(regions), rng.randint(2, 40)] for i in range(60)]
    with open(out / "ticket-sales.csv", "w", newline="", encoding="utf-8") as f:
        w = csv.writer(f); w.writerow(["ticket_id", "sale_date", "region", "tickets"]); w.writerows(rows)
    by = {r: sum(x[3] for x in rows if x[2] == r) for r in regions}
    answers["csv_total"] = sum(by.values()); answers["csv_by_region"] = by
    assert len(set(by.values())) == 4, "the best region must not be a tie"

    book = openpyxl.Workbook(); book.properties.created = book.properties.modified = datetime(*STAMP)
    sheet = book.active; sheet.title = "Expenses"; sheet.append(["item", "category", "amount"])
    cats = ["Tools", "Food", "Travel"]; spent = [[f"Item {i + 1}", rng.choice(cats), rng.randint(500, 9900) / 100] for i in range(24)]
    for r in spent: sheet.append(r)
    book.save(out / "expenses.xlsx")
    answers["xlsx_total"] = round(sum(r[2] for r in spent), 2)
    answers["xlsx_rows"] = len(spent)

    for name, text in {
        "meeting.md": "# January meeting\n\nThe club voted to repaint the boathouse green. Twelve members came.\n",
        "keys.txt": "The spare key is kept by Tomas, who lives at number 14.\n",
        "race.txt": "The spring race is 5 miles. Last year the winner was Ines Duarte.\n",
    }.items():
        (notes / name).write_text(text, encoding="utf-8", newline="\n")

    db = out / "library.db"
    db.unlink(missing_ok=True)
    con = sqlite3.connect(db)
    con.executescript("CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT, shelf TEXT, copies INTEGER); CREATE TABLE loans (id INTEGER PRIMARY KEY, book_id INTEGER, returned INTEGER);")
    shelves = ["Fiction", "History", "Science", "Travel"]
    weights = [14, 10, 8, 5]
    books = [(i + 1, f"Book {i + 1}", s, rng.randint(1, 6)) for i, s in enumerate(s for s, n in zip(shelves, weights) for _ in range(n))]
    con.executemany("INSERT INTO books VALUES (?,?,?,?)", books)
    loans = [(i + 1, rng.randint(1, len(books)), int(rng.random() < 0.7)) for i in range(90)]
    con.executemany("INSERT INTO loans VALUES (?,?,?)", loans)
    con.commit(); con.close()
    answers["db_books"] = len(books)
    answers["db_not_returned"] = sum(1 for x in loans if not x[2])
    answers["db_by_shelf"] = dict(zip(shelves, weights))

    (out / "answers.json").write_text(json.dumps(answers, indent=2) + "\n", encoding="utf-8")
    bundle = out.parent / "plugable-chat-test-files.zip"
    with zipfile.ZipFile(bundle, "w", zipfile.ZIP_DEFLATED) as z:
        for p in sorted(out.rglob("*")):
            if p.is_file() and p.name != "answers.json" and not p.name.startswith("."):
                z.writestr(zipfile.ZipInfo("plugable-chat-test-files/" + p.relative_to(out).as_posix(), STAMP), p.read_bytes(), zipfile.ZIP_DEFLATED)
    print(json.dumps(answers), bundle.stat().st_size)


main()
