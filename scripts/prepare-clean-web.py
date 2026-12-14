# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["aiohttp==3.13.5", "fsspec==2026.2.0", "pyarrow==23.0.1"]
# ///
"""Collect clean-looking web sentences to tune the context spike's margins (#106).

The sentences come from another file of the FineWeb dataset than the word pairs (ODC-By
1.0). Nobody checked them, so a few hold real mistakes. They show how often an engine
changes ordinary text, not how often it is wrong. Keep the output outside the checkout.
"""

import argparse
import hashlib
import json
from pathlib import Path
import re

import fsspec
import pyarrow.parquet as pq

REVISION = "9bb295ddab0e05d785b879661af7260fed5140fc"
URL = f"https://huggingface.co/datasets/HuggingFaceFW/fineweb/resolve/{REVISION}/sample/10BT/007_00000.parquet"
FREQUENCIES = Path(__file__).resolve().parents[1] / "crates/gram-spelling/data/frequency_dictionary_en_82_765.txt"
SENTENCE = re.compile(r"[A-Z][A-Za-z ,;:'()-]*[.!?]")
COUNT = 2_000


def sentences(text, known):
    """Whole sentences of 6 to 30 words in which every word is in the frequency list."""
    for sentence in re.split(r"(?<=[.!?])\s+|\n+", text):
        words = re.findall(r"[A-Za-z']+", sentence)
        if (SENTENCE.fullmatch(sentence) and 6 <= len(sentence.split()) <= 30
                and all(word.lower() in known or "'" in word for word in words)):
            yield sentence


def collect(known):
    found = []
    with fsspec.open(URL, "rb") as stream:
        source = pq.ParquetFile(stream)
        for group in range(source.metadata.num_row_groups):
            table = source.read_row_group(group, columns=["text", "language_score"])
            for text, score in zip(*(column.to_pylist() for column in table.columns)):
                choices = list(sentences(text, known)) if score >= 0.95 else []
                if choices:
                    # One sentence per page, picked by the page's own hash.
                    digest = int(hashlib.sha256(text.encode()).hexdigest(), 16)
                    sentence = choices[digest % len(choices)]
                    if sentence not in found:
                        found.append(sentence)
                if len(found) == COUNT:
                    return found
    raise ValueError("too few sentences")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="JSON file outside the source tree")
    output = parser.parse_args().output.resolve()
    if output.is_relative_to(Path(__file__).resolve().parents[1]):
        parser.error("write outside the source tree")
    known = {line.split(" ")[0] for line in FREQUENCIES.read_text("utf-8-sig").splitlines()}
    rows = [
        {"id": f"web-{index}", "kind": "control", "category": "web", "source": "fineweb",
         "input": sentence, "accept": [sentence]}
        for index, sentence in enumerate(collect(known), 1)
    ]
    output.write_text(json.dumps(rows))
    print(f"{len(rows)} sentences, sha256 {hashlib.sha256(output.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    main()
