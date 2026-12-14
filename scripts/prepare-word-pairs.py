# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["numpy==2.4.4", "pyarrow==23.0.1"]
# ///
"""Count word pairs for the context spike (#106) in one pinned FineWeb file.

FineWeb is published under ODC-By 1.0 (https://huggingface.co/datasets/HuggingFaceFW/fineweb).
The output holds counts turned into costs. It holds no text beyond the words themselves,
and only words that gram's bundled frequency list already has, with their contractions
and possessives.
"""

import argparse
import hashlib
from multiprocessing import Pool
from pathlib import Path
import re
import struct
import sys
import urllib.request

import numpy as np
import pyarrow.parquet as pq

REVISION = "9bb295ddab0e05d785b879661af7260fed5140fc"
SOURCE = "sample/10BT/000_00000.parquet"
URL = f"https://huggingface.co/datasets/HuggingFaceFW/fineweb/resolve/{REVISION}/{SOURCE}"
SOURCE_SHA256 = "6b552ea48424648dc86d00df276f93fdfc55e9ad342ce3e4affc23a3a370792b"
OUTPUT_SHA256 = "06ea143b28806ffb7923923846c9afa75a6f89bc0068f714ae16f260f4afcf31"
PAIRS = 2_000_000
FREQUENCIES = Path(__file__).resolve().parents[1] / "crates/gram-spelling/data/frequency_dictionary_en_82_765.txt"

# The reader in crates/gram-core/src/engines/word_pairs.rs splits text the same way.
TOKEN = re.compile(r"[^\W\d_]+(?:'[^\W\d_]+)*|\d[\d.,]*|[.!?\n]|[^\w\s]")
SPECIAL = ["<s>", "<num>", ","]
UNKNOWN = -1
MIN_WORD, MIN_PAIR = 200, 8
DISCOUNT = 0.75

ids = {}


def load_vocabulary():
    words = [line.split(" ")[0] for line in FREQUENCIES.read_text("utf-8-sig").splitlines()]
    words = [word for word in words if word.isalpha()]
    known = set(words)
    extra = {f"{word}'s" for word in words}
    for stem in "do does did is was are were has have had wo ca could would should must need ai might".split():
        extra.add(f"{stem}n't")
    for start in "i you he she it we they who what that there here where how let".split():
        extra.update(f"{start}'{end}" for end in ("m", "re", "ve", "ll", "d", "s"))
    return SPECIAL + sorted(known) + sorted(extra - known)


def start_worker(words):
    ids.update({word: index for index, word in enumerate(words)})


def token_id(token):
    first = token[0]
    if first.isalpha():
        return ids.get(token, UNKNOWN)
    if first.isdigit():
        return 1
    return 0 if first in ".!?\n" else 2


def count(job):
    path, group = job
    size = len(ids)
    singles = np.zeros(size, np.int64)
    codes = []
    for text in pq.ParquetFile(path).read_row_group(group, columns=["text"])["text"].to_pylist():
        tokens = [token_id(token) for token in TOKEN.findall(text.lower().replace("’", "'"))]
        # A line and a sentence both start after `<s>`.
        row = np.array([0, *tokens, 0], np.int64)
        row = row[np.r_[True, (row[1:] != 0) | (row[:-1] != 0)]]
        singles += np.bincount(row[row >= 0], minlength=size)
        left, right = row[:-1], row[1:]
        kept = (left >= 0) & (right >= 0)
        codes.append(left[kept] * size + right[kept])
    pairs, counts = np.unique(np.concatenate(codes), return_counts=True)
    return singles, pairs, counts


def merge(parts):
    pairs = np.concatenate([part[0] for part in parts])
    counts = np.concatenate([part[1] for part in parts])
    unique, where = np.unique(pairs, return_inverse=True)
    return unique, np.bincount(where, weights=counts).astype(np.int64)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path, help="directory outside the source tree")
    parser.add_argument("--pairs", type=int, default=PAIRS, help="how many word pairs to keep")
    parser.add_argument("--processes", type=int, default=4)
    args = parser.parse_args()
    cache = args.cache.resolve()
    if cache.is_relative_to(Path(__file__).resolve().parents[1]):
        parser.error("use an asset cache outside the source tree")
    cache.mkdir(parents=True, exist_ok=True)
    source = cache / "fineweb-10BT-000.parquet"
    if not source.is_file():
        urllib.request.urlretrieve(URL, source)
    with source.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != SOURCE_SHA256:
            raise ValueError("unexpected FineWeb file")

    words = load_vocabulary()
    singles, waiting, total = np.zeros(len(words), np.int64), [], None
    groups = pq.ParquetFile(source).metadata.num_row_groups
    with Pool(args.processes, start_worker, (words,)) as pool:
        for one, pairs, counts in pool.imap_unordered(count, [(source, group) for group in range(groups)]):
            singles += one
            waiting.append((pairs, counts))
            if len(waiting) == 64:
                total = merge(waiting + ([total] if total else []))
                waiting = []
    pairs, counts = merge(waiting + ([total] if total else []))

    size = len(words)
    kept = (singles[pairs // size] >= MIN_WORD) & (singles[pairs % size] >= MIN_WORD) & (counts >= MIN_PAIR)
    pairs, counts = pairs[kept], counts[kept]
    if len(pairs) > args.pairs:
        best = np.sort(np.argsort(-counts, kind="stable")[: args.pairs])
        pairs, counts = pairs[best], counts[best]

    # Number the kept words alphabetically and write rows of (second word, cost).
    used = np.flatnonzero(singles >= MIN_WORD)
    order = sorted(used, key=lambda index: words[index].encode())
    number = np.full(size, -1, np.int64)
    number[order] = np.arange(len(order))
    left, right = number[pairs // size], number[pairs % size]
    sort = np.lexsort((right, left))
    left, right, counts = left[sort], right[sort], counts[sort]
    uses = singles[order]
    discounted = counts - DISCOUNT
    cost = -np.log(discounted / uses[left])
    rest = np.clip(1 - np.bincount(left, discounted, len(order)) / uses, 1e-3, 1)
    rows = np.r_[0, np.cumsum(np.bincount(left, minlength=len(order)))]
    text = "\n".join(words[index] for index in order).encode()
    output = cache / "word-pairs.bin"
    with output.open("wb") as stream:
        stream.write(struct.pack("<4sIII", b"GWP1", len(order), len(right), len(text)))
        for array, kind in [
            (-np.log(uses / singles.sum()), "<f4"), (-np.log(rest), "<f4"), (rows, "<u4"), (right, "<u4"),
            # Sixteenths of a nat. Rarer pairs than e^-15.9 all cost the same.
            (np.clip(np.round(cost * 16), 0, 255), "u1"),
        ]:
            stream.write(array.astype(kind).tobytes())
        stream.write(text)
    digest = hashlib.sha256(output.read_bytes()).hexdigest()
    print(f"{singles.sum():,} words and marks, {len(order):,} kept words, {len(right):,} pairs, "
          f"{output.stat().st_size:,} bytes, sha256 {digest}", file=sys.stderr)
    if args.pairs == PAIRS and digest != OUTPUT_SHA256:
        raise ValueError("word-pairs.bin: unexpected SHA-256")
    print(output)


if __name__ == "__main__":
    main()
