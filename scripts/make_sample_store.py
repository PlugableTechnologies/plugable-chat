#!/usr/bin/env python3
"""Make the synthetic store database: the sample that ships with the app and the release-gate test data.

  python3 scripts/make_sample_store.py                      # rebuild the shipped sample and its questions
  python3 scripts/make_sample_store.py --check              # fail if the committed files differ
  python3 scripts/make_sample_store.py --seed 7 --out DIR   # different data, same questions

Every name and number is invented. The expected answers are counted here from the rows before they are
written, never by a query, so a wrong query cannot agree with a wrong answer. A new seed gives a model data
it cannot have seen. The data has what real stores have: joins, blank fields, dates kept as text, mixed
capitals and a category nobody has ordered.
"""
import argparse
import datetime as dt
import json
import random
import sqlite3
import sys
import tempfile
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SHIPPED_DB = ROOT / "sample-data/sample-store.db"
SHIPPED_QUESTIONS = ROOT / "infra/aws-gpu/store-questions.json"
SEED = 2026

SCHEMA = """
CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT, city TEXT NOT NULL, signup_date TEXT NOT NULL);
CREATE TABLE products (id INTEGER PRIMARY KEY, name TEXT NOT NULL, category TEXT NOT NULL, list_price INTEGER NOT NULL);
CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customers(id), order_date TEXT NOT NULL, status TEXT NOT NULL);
CREATE TABLE order_items (order_id INTEGER NOT NULL REFERENCES orders(id), product_id INTEGER NOT NULL REFERENCES products(id), quantity INTEGER NOT NULL, unit_price INTEGER NOT NULL);
CREATE TABLE returns (id INTEGER PRIMARY KEY, order_id INTEGER NOT NULL REFERENCES orders(id), return_date TEXT NOT NULL, reason TEXT);
"""
FIRST = "Ada Ben Cleo Dev Elin Femi Gus Hana Ivo Jun Kaya Leo Mina Nils Ola Priya Quin Rosa Sami Tess Uma Viktor Wren Yara Zane".split()
LAST = "Abbott Brook Castell Dune Eriksen Fable Grove Hollis Imai Jansen Kestrel Lund Marlow Novak Okoye Pike Quill Rowan Sorel Thorne".split()
CITIES = ["Portland", "Austin", "Denver", "Madison", "Tucson", "Savannah", "Boise", "Albany"]
CATEGORIES = {
    "Docking Stations": ["Harbor", "Pier", "Quay", "Marina", "Jetty"],
    "USB-C hubs": ["Clover", "Fern", "Sorrel", "Bramble", "Thistle", "Nettle"],
    "monitors": ["Vista", "Meridian", "Horizon", "Summit"],
    "Desk lamps": ["Glow", "Ember", "Beacon", "Lantern", "Halo"],
    "Cables & Adapters": ["Braid", "Tether", "Link", "Strand", "Cord", "Bridge", "Splice"],
    "Webcams": ["Iris", "Focus", "Prism"],
    "Gift Cards": ["Welcome"],  # in the catalog, never ordered
}
STATUSES = ["Delivered", "Shipped", "cancelled", "Pending"]
REASONS = ["Changed mind", "damaged in transit", "Wrong item", "Does not fit", None]


class Dice:
    """Only `random()`, whose sequence Python guarantees across versions; `choice` and `randint` are not."""

    def __init__(self, seed):
        self.next = random.Random(seed).random

    def below(self, n):
        return int(self.next() * n)

    def pick(self, items):
        return items[self.below(len(items))]

    def weighted(self, items, weights):
        point = self.next() * sum(weights)
        for item, weight in zip(items, weights):
            point -= weight
            if point < 0:
                return item
        return items[-1]

    def weights(self, n):
        """A clear ranking in an order that depends on the seed."""
        ranks = [2.0 * 0.7 ** i for i in range(n)]
        return [ranks.pop(self.below(len(ranks))) for _ in range(n)]


def build(seed):
    d = Dice(seed)
    start = dt.date(2024, 1, 1)
    day = lambda n: (start + dt.timedelta(days=n)).isoformat()
    city_w, reason_w = d.weights(len(CITIES)), d.weights(len(REASONS))
    customers = []
    for i in range(1, 401):
        name = d.pick(FIRST) + " " + d.pick(LAST)
        email = None if d.next() < 0.12 else f"{name.lower().replace(' ', '.')}{i}@example.com"
        customers.append((i, name, email, d.weighted(CITIES, city_w), day(d.below(500))))
    products = []
    for category, names in CATEGORIES.items():
        for name in names:
            products.append((len(products) + 1, name, category, 15 + d.below(280)))
    sold = [c for c in CATEGORIES if c != "Gift Cards"]
    category_w, month_w = d.weights(len(sold)), [0.6 + d.next() for _ in range(24)]
    orders, items, returns = [], [], []
    for i in range(1, 5001):
        month = d.weighted(range(24), month_w)
        date = dt.date(2024 + month // 12, month % 12 + 1, 1 + d.below(28))
        orders.append((i, 1 + d.below(len(customers)), date.isoformat(), d.weighted(STATUSES, [80, 9, 6, 5])))
        for _ in range(1 + d.below(3)):
            category = d.weighted(sold, category_w)
            product = d.pick([p for p in products if p[2] == category])
            discount = d.weighted([0, 5, 10], [7, 2, 1])
            items.append((i, product[0], 1 + d.below(4), product[3] - discount))
        if d.next() < 0.07:
            returns.append((len(returns) + 1, i, (date + dt.timedelta(days=2 + d.below(25))).isoformat(), d.weighted(REASONS, reason_w)))
    return {"customers": customers, "products": products, "orders": orders, "order_items": items, "returns": returns}


def questions(data):
    category = {p[0]: p[2] for p in data["products"]}
    year = {o[0]: o[2][:4] for o in data["orders"]}
    units, cities = Counter(), Counter(c[3] for c in data["customers"])
    for order, product, quantity, _ in data["order_items"]:
        units[category[product]] += quantity
    months = Counter(o[2][:7] for o in data["orders"] if o[2].startswith("2025"))
    reasons = Counter(r[3] for r in data["returns"] if r[3])
    revenue = sum(q * price for order, _, q, price in data["order_items"] if year[order] == "2025")

    def top(counter, n):
        ranked = counter.most_common()
        # A tie at the cut has no single right answer; the caller tries the next seed.
        if len(ranked) > n and ranked[n - 1][1] == ranked[n][1]:
            raise ValueError("tie")
        return ranked[:n]

    def ask(name, question, *expect):
        return {"name": name, "question": question, "expect": [f"{e:,}" if isinstance(e, int) else e for e in expect]}

    (city, city_n), = top(cities, 1)
    (reason, reason_n), = top(reasons, 1)
    (_, month_n), = top(months, 1)
    return [
        ask("total", "How many orders are in the orders table?", len(data["orders"])),
        ask("categories", "What are the top 3 product categories by units sold, and how many units each?",
            *[part for row in top(units, 3) for part in row]),
        ask("blank", "How many customers have no email address?", sum(c[2] is None for c in data["customers"])),
        ask("city", "Which city has the most customers, and how many?", city, city_n),
        ask("month", "How many orders were placed in the busiest month of 2025?", month_n),
        ask("returns", "What is the most common known return reason, and how many returns have it?", reason, reason_n),
        ask("capitals", "How many different products are in the USB-C hubs category?", sum(p[2] == "USB-C hubs" for p in data["products"])),
        ask("revenue", "What was the total revenue in 2025 from all order items? Revenue is quantity times unit_price.", revenue),
    ]


def write_db(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"")
    db = sqlite3.connect(path)
    db.executescript(SCHEMA)
    for table, rows in data.items():
        db.executemany(f"INSERT INTO {table} VALUES ({','.join('?' * len(rows[0]))})", rows)
    db.commit()
    db.execute("VACUUM")
    db.close()


def contents(path):
    db = sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True)
    try:
        return "\n".join(db.iterdump())
    finally:
        db.close()


def as_json(rows):
    return "[\n" + ",\n".join("  " + json.dumps(r) for r in rows) + "\n]\n"


def main():
    args = argparse.ArgumentParser()
    args.add_argument("--seed", type=int, default=SEED)
    args.add_argument("--out", type=Path)
    args.add_argument("--check", action="store_true")
    args = args.parse_args()
    data = build(args.seed)
    try:
        asked = questions(data)
    except ValueError:
        sys.exit(f"Seed {args.seed} gives a tie, so a question has two right answers. Use another seed.")
    if args.check:
        with tempfile.TemporaryDirectory() as tmp:
            fresh = Path(tmp) / "store.db"
            write_db(fresh, data)
            # Compare rows, not bytes: the file layout depends on the SQLite version.
            if contents(fresh) != contents(SHIPPED_DB):
                sys.exit(f"{SHIPPED_DB} does not match this script. Run it without --check.")
        if SHIPPED_QUESTIONS.read_text() != as_json(asked):
            sys.exit(f"{SHIPPED_QUESTIONS} does not match this script. Run it without --check.")
        print("sample store matches its script")
        return
    db = args.out / "sample-store.db" if args.out else SHIPPED_DB
    write_db(db, data)
    (args.out / "store-questions.json" if args.out else SHIPPED_QUESTIONS).write_text(as_json(asked))
    print(db, f"{db.stat().st_size:,} bytes,", {k: len(v) for k, v in data.items()})


if __name__ == "__main__":
    main()
