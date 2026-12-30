#!/usr/bin/env python3
"""Invented notes, a word index and hashed vectors for the private folder trial.

notes DIR COUNT SEED   stdin: secret word, secret name token (one per line)
bulk DIR COUNT SEED NEEDLE
index ROOT             builds ROOT/.index/words.json and ROOT/.index/vectors.f32
query ROOT             stdin: word; prints the files the index names for it

Secret words come on stdin so they never appear in a command line.
"""

import array
import hashlib
import json
import os
import random
import re
import sys

VOCAB = (
    "meeting invoice garden river window ladder report budget kettle orange "
    "plan contract delivery promise answer letter summer bridge pencil walk "
    "yellow market station ticket doctor cousin repair roof paint harbour"
).split()
DIMS = 128


def sentence(rng, n):
    return " ".join(rng.choice(VOCAB) for _ in range(n))


def write(path, text):
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def notes(directory, count, seed):
    word, name = (line.strip() for line in sys.stdin.read().splitlines()[:2])
    rng = random.Random(seed)
    os.makedirs(directory, exist_ok=True)
    for i in range(count):
        write(os.path.join(directory, f"note-{i:04d}.md"), sentence(rng, 60) + "\n")
    write(
        os.path.join(directory, f"note-{name}.md"),
        f"{sentence(rng, 20)} {word} {sentence(rng, 20)}\n",
    )


def bulk(directory, count, seed, needle):
    rng = random.Random(seed)
    for i in range(count):
        sub = os.path.join(directory, f"d{i // 100:03d}")
        os.makedirs(sub, exist_ok=True)
        size = rng.randint(200, 4000)
        text = sentence(rng, size // 6)[:size]
        if i == count // 2:
            text = needle + " " + text
        write(os.path.join(sub, f"f{i:05d}.txt"), text + "\n")


def tokens(text):
    return re.findall(r"[A-Za-z0-9-]+", text.lower())


def vector(words):
    v = [0.0] * DIMS
    for w in words:
        h = int.from_bytes(hashlib.sha256(w.encode()).digest()[:4], "little")
        v[h % DIMS] += 1.0 if h & 1 << 31 else -1.0
    norm = sum(x * x for x in v) ** 0.5 or 1.0
    return [x / norm for x in v]


def index(root):
    src = os.path.join(root, "notes")
    words, vecs, names = {}, array.array("f"), []
    for name in sorted(os.listdir(src)):
        with open(os.path.join(src, name), encoding="utf-8") as f:
            toks = tokens(f.read())
        for t in set(toks):
            words.setdefault(t, []).append(name)
        vecs.extend(vector(toks))
        names.append(name)
    out = os.path.join(root, ".index")
    os.makedirs(out, exist_ok=True)
    write(os.path.join(out, "words.json"), json.dumps(words))
    write(os.path.join(out, "files.json"), json.dumps(names))
    with open(os.path.join(out, "vectors.f32"), "wb") as f:
        vecs.tofile(f)


def query(root):
    word = sys.stdin.read().strip().lower()
    with open(os.path.join(root, ".index", "words.json"), encoding="utf-8") as f:
        for name in json.load(f).get(word, []):
            print(name)


def main(argv):
    cmd = argv[1]
    if cmd == "notes":
        notes(argv[2], int(argv[3]), int(argv[4]))
    elif cmd == "bulk":
        bulk(argv[2], int(argv[3]), int(argv[4]), argv[5])
    elif cmd == "index":
        index(argv[2])
    elif cmd == "query":
        query(argv[2])
    else:
        raise SystemExit(f"unknown command {cmd}")


if __name__ == "__main__":
    main(sys.argv)
