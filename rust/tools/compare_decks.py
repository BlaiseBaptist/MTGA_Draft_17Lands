#!/usr/bin/env python3
"""Compare the decks Python and Rust build from the same pools.

Usage (repository root, the Python app's venv):
    .venv/bin/python rust/tools/compare_decks.py DATASET.json [--pools 10]

Deals seeded draft- and Sealed-sized pools from the dataset. Suggested decks
and Sealed shells must hold the same cards; scores may differ by one point.
"""
from __future__ import annotations

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile

REPO = Path(__file__).resolve().parents[2]


def python_side(dataset_path, names):
    from src.advisor.deck_builder import suggest_deck
    from src.configuration import Configuration
    from src.dataset import Dataset
    from src.sealed_logic import SealedSession, generate_sealed_shells
    from src.set_metrics import SetMetrics

    dataset = Dataset(False)
    dataset.open_file(str(dataset_path))
    metrics = SetMetrics(dataset)
    pool = [dict(card) for name in names for card in dataset.get_data_by_name([name])]

    def count(cards):
        counts = Counter()
        for card in cards:
            counts[card["name"]] += card.get("count", 1)
        return dict(counts)

    decks = suggest_deck([dict(c) for c in pool], metrics, Configuration())
    session = SealedSession("parity")
    session.load_pool([dict(c) for c in pool])
    generate_sealed_shells(session, metrics)
    return {
        "decks": [{"rating": round(d["rating"]), "deck": count(d["deck_cards"])} for d in decks.values()],
        "shells": {n: dict(v.main_deck_counts) for n, v in session.variants.items()},
    }


def deal(cards, size, seed):
    rng = random.Random(seed)
    weights = {"common": 10, "uncommon": 5, "rare": 2, "mythic": 1}
    names = [n for n, _ in cards]
    return rng.choices(names, [weights.get(r, 1) for _, r in cards], k=size)


def differences(python, rust):
    found = []
    if len(python["decks"]) != len(rust["decks"]):
        found.append(f"{len(python['decks'])} decks in Python, {len(rust['decks'])} in Rust")
    for i, (p, r) in enumerate(zip(python["decks"], rust["decks"])):
        if p["deck"] != r["deck"]:
            a, b = Counter(p["deck"]), Counter(r["deck"])
            found.append(f"deck {i}: only Python {dict(a - b)}, only Rust {dict(b - a)}")
        if abs(p["rating"] - r["rating"]) > 1:
            found.append(f"deck {i}: rated {p['rating']} and {r['rating']}")
    if python["shells"] != rust["shells"]:
        for name in sorted(set(python["shells"]) | set(rust["shells"])):
            a = Counter(python["shells"].get(name)), Counter(rust["shells"].get(name))
            if a[0] != a[1]:
                found.append(f"shell {name}: only Python {dict(a[0] - a[1])}, only Rust {dict(a[1] - a[0])}")
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("dataset", type=Path)
    parser.add_argument("--pools", type=int, default=10)
    args = parser.parse_args()
    dataset = args.dataset.resolve()
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "mtga_core", "--example", "deck_parity"],
                   cwd=REPO / "rust", check=True)
    binary = REPO / "rust/target/release/examples/deck_parity"
    ratings = json.loads(dataset.read_text())["card_ratings"].values()
    cards = sorted({(c["name"], c.get("rarity", "")) for c in ratings if "Basic" not in c.get("types", [])})

    failed = 0
    with tempfile.TemporaryDirectory() as scratch:
        # The Python modules use the current folder for their data.
        os.chdir(scratch)
        sys.path.insert(0, str(REPO))
        for seed in range(args.pools):
            size = 84 if seed % 2 else 42
            names = deal(cards, size, seed)
            Path("pool.json").write_text(json.dumps(names))
            rust = json.loads(subprocess.check_output([binary, dataset, "pool.json"]))
            found = differences(python_side(dataset, names), rust)
            failed += bool(found)
            lands = {sum(n for c, n in s.items() if c in ("Plains", "Island", "Swamp", "Mountain", "Forest"))
                     for s in rust["shells"].values()}
            print(f"pool {seed} ({size} cards): {'; '.join(found) or 'same'}  [basics in shells: {sorted(lands)}]")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
