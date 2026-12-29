#!/usr/bin/env python3
"""Build the user guide and testing guide PDFs from docs/*.md and docs/images/guide/.

    python scripts/guide/build.py --out DIR --version v1.0.0-rc4 [--draft]

The Markdown is the only source, so GitHub and the PDF cannot disagree. A final build stops on a missing picture or an
unfilled {{RESULT}}; --draft shows a labelled box instead. Needs the markdown and playwright packages and Chrome, which
runs headless.
"""
import argparse
import html
import re
import sys
from datetime import date
from pathlib import Path

import markdown

ROOT = Path(__file__).resolve().parents[2]
GUIDES = {
    "user-guide": ("Plugable Chat", "User guide", "Install it, ask questions, and use your own data."),
    "testing-guide": ("Plugable Chat", "Testing guide", "Check a new version step by step, and tell us what you find."),
}
CSS = """
@page { size: Letter; margin: 0.75in 0.8in 0.85in; }
* { box-sizing: border-box; }
body { font: 10.5pt/1.5 "Proxima Nova", Arial, Helvetica, sans-serif; color: #333; margin: 0; }
.cover { height: 9.3in; display: flex; flex-direction: column; break-after: page; }
.cover img { width: 2.3in; } .cover .t { margin-top: 2.3in; border-left: 6px solid #006341; padding-left: 22pt; }
.cover .p { font-size: 17pt; color: #53565a; } .cover .g { font-size: 40pt; font-weight: 700; color: #006341; line-height: 1.1; }
.cover .s { font-size: 14pt; margin-top: 10pt; } .cover .m { margin-top: auto; color: #53565a; }
h1 { font-size: 21pt; color: #006341; break-before: page; margin: 0 0 8pt; }
h2 { font-size: 16pt; color: #006341; margin: 22pt 0 5pt; padding-top: 8pt; border-top: 1px solid #cfd8d4; break-after: avoid; }
h3 { font-size: 12pt; margin: 13pt 0 3pt; break-after: avoid; } p { margin: 6pt 0; orphans: 3; widows: 3; }
li { margin: 3pt 0; } a { color: #006341; }
table { border-collapse: collapse; width: 100%; margin: 8pt 0; font-size: 9.7pt; } tr { break-inside: avoid; }
th, td { border: 1px solid #d5dad8; padding: 5pt 7pt; text-align: left; vertical-align: top; } th { background: #eaf3ef; }
code { background: #f1f3f2; padding: 1pt 3pt; border-radius: 3pt; font-size: 9.3pt; }
figure { margin: 9pt 0 12pt; break-inside: avoid; } .shot { position: relative; display: table; margin: 0 auto; }
.shot img { display: block; max-width: 100%; max-height: 4.1in; border: 1px solid #c4cbc8; border-radius: 5pt; }
.ring { position: absolute; border: 2pt solid #e63f8b; border-radius: 4pt; }
.num { position: absolute; width: 15pt; height: 15pt; border-radius: 50%; background: #e63f8b; color: #fff; font: 700 9pt/15pt Arial; text-align: center; transform: translate(-60%, -60%); }
figcaption { font-size: 9.2pt; color: #53565a; margin-top: 5pt; text-align: center; }
.missing { height: 2.2in; width: 6.4in; border: 1.5pt dashed #88888d; border-radius: 5pt; background: #f6f7f7; color: #53565a; display: flex; align-items: center; justify-content: center; font-size: 10pt; }
.box { display: inline-block; width: 10pt; height: 10pt; border: 1.2pt solid #333; border-radius: 2pt; vertical-align: -1pt; margin-right: 2pt; }
.step { break-inside: avoid; border-left: 4pt solid #006341; background: #f7faf9; padding: 6pt 11pt; margin: 12pt 0 6pt; }
.fill td:first-child { width: 45%; } .fill td { height: 25pt; } .keep { break-inside: avoid; }
.blank { display: inline-block; width: 1.9in; border-bottom: 1pt solid #333; }
.toc { columns: 2; padding: 0; list-style: none; } .pending { background: #fff3cd; }
"""


def figure(alt, src, draft, problems):
    import json
    png = ROOT / "docs" / src
    cap = f"<figcaption>{html.escape(alt)}</figcaption>"
    if not png.exists():
        problems.append(f"missing picture {src}")
        return f'<figure><div class="shot"><div class="missing">Picture to come: {png.stem}</div></div>{cap}</figure>'
    marks = ""
    side = png.with_suffix(".json")
    info = json.loads(side.read_text()) if side.exists() else {"marks": []}
    want = len(re.findall(r"(?:^|\s)\d: ", alt))
    if want != len(info["marks"]) and want:
        problems.append(f"{src}: the caption numbers {want} things, the picture marks {len(info['marks'])}")
    for i, m in enumerate(info["marks"] if want else [], 1):
        x, y, w, h = (100 * m[k] for k in "xywh")
        marks += f'<span class="ring" style="left:{x:.2f}%;top:{y:.2f}%;width:{w:.2f}%;height:{h:.2f}%"></span><span class="num" style="left:{x:.2f}%;top:{y:.2f}%">{i}</span>'
    return f'<figure><div class="shot"><img src="{png.as_uri()}">{marks}</div>{cap}</figure>'


def page(name, version, draft, problems):
    product, title, sub = GUIDES[name]
    text = (ROOT / "docs" / f"{name}.md").read_text(encoding="utf-8")
    text = re.sub(r"^# .*\n", "", text, count=1)
    figures = []
    def keep(m):
        figures.append(figure(m[1], m[2], draft, problems))
        return f"\n\nFIGURE{len(figures) - 1}END\n\n"
    text = re.sub(r"!\[([^\]]*)\]\(([^)]+)\)", keep, text)
    for r in re.findall(r"\{\{(\w+)\}\}", text):
        problems.append(f"{name}: result {r} is not filled in")
    text = re.sub(r"\{\{(\w+)\}\}", r'<span class="pending">[result to come: \1]</span>', text)
    # Each lettered test step prints as one block, so its Pass and Fail boxes never land on the next page.
    text = re.sub(r"^(\*\*[A-D]\d+\..*?)(?=\n\n)", lambda m: '<div class="step" markdown="1">\n' + m[1].replace("\n", "  \n") + "\n</div>", text, flags=re.M | re.S)
    text = re.sub(r"_{4,}", '<span class="blank"></span>', text)
    text = text.replace("[ ]", '<span class="box"></span>')
    body = markdown.markdown(text, extensions=["tables", "md_in_html", "sane_lists", "toc"])
    body = re.sub(r"<p>FIGURE(\d+)END</p>", lambda m: figures[int(m[1])], body)
    body = body.replace("<table>\n<thead>\n<tr>\n<th>Fill in</th>", '<table class="fill">\n<thead>\n<tr>\n<th>Fill in</th>')
    body = re.sub(r"<table>(?=(?:(?!</table>).)*class=\"box\")", '<table class="keep">', body, flags=re.S)
    if "FIGURE" in body:
        problems.append(f"{name}: a picture was not placed")
    level = "h1" if name == "testing-guide" else "h2"
    toc = "".join(f'<li><a href="#{i}">{t}</a></li>' for i, t in re.findall(rf'<{level} id="([^"]+)">(.*?)</{level}>', body))
    logo = (ROOT / "public" / "plugable-logo.png").as_uri()
    note = " &middot; DRAFT, not for sending" if draft else ""
    return f"""<!doctype html><html lang="en"><head><meta charset="utf-8"><title>{product} {title.lower()}</title><style>{CSS}</style></head><body>
<div class="cover"><img src="{logo}"><div class="t"><div class="p">{product}</div><div class="g">{title}</div><div class="s">{sub}</div></div>
<div class="m">For version {html.escape(version)} &middot; {date.today():%B %-d, %Y}{note}</div></div>
<h3>In this guide</h3><ul class="toc">{toc}</ul>{body}</body></html>"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True, type=Path)
    ap.add_argument("--version", required=True)
    ap.add_argument("--draft", action="store_true")
    a = ap.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    problems = []
    pages = {n: page(n, a.version, a.draft, problems) for n in GUIDES}
    if problems and not a.draft:
        sys.exit("not built:\n- " + "\n- ".join(sorted(set(problems))))
    from playwright.sync_api import sync_playwright
    with sync_playwright() as p:
        b = p.chromium.launch(channel="chrome", headless=True)
        for name, text in pages.items():
            src = a.out / f"{name}.html"
            src.write_text(text, encoding="utf-8")
            t = b.new_page()
            t.goto(src.resolve().as_uri())
            pdf = a.out / f"{date.today():%Y-%m-%d}-plugable-chat-{name}{'-draft' if a.draft else ''}.pdf"
            foot = f'<div style="font:8pt Arial;color:#777;width:100%;padding:0 .8in;display:flex;justify-content:space-between"><span>{" ".join(GUIDES[name][:2])} · {html.escape(a.version)}</span><span class="pageNumber"></span></div>'
            t.pdf(path=str(pdf), prefer_css_page_size=True, print_background=True, display_header_footer=True, header_template="<span></span>", footer_template=foot, outline=True, tagged=True)
            print(pdf)
        b.close()
    if problems:
        print(f"{len(set(problems))} things still to fill in")


main()
