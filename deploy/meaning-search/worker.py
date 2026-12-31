#!/usr/bin/env python3
"""Offline meaning search for one open vault. No network listener or query logs."""

import argparse
import fcntl
import hashlib
import json
import os
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from socketserver import UnixStreamServer
from zipfile import BadZipFile

import numpy as np
import onnxruntime as ort
from tokenizers import Tokenizer

MAX_BODY = 4 * 1024 * 1024
DIMENSIONS = 384
CACHE_VERSION = b"e5-v1:256-tokens:mean-pool"


def mean_pool(hidden, mask):
    summed = (hidden * mask[:, :, None]).sum(axis=1)
    return (summed / np.maximum(np.linalg.norm(summed, axis=1, keepdims=True), 1e-12)).astype("float32")


def rank(ids, vectors, query):
    scores = vectors @ query
    order = np.argsort(-scores, kind="stable")[:5]
    return [ids[i] for i in order]


def keys_for(model_key, documents):
    return [hashlib.sha256(model_key + doc["text"].encode()).hexdigest() for doc in documents]


class Search:
    def __init__(self, vault, model):
        model_path = model / "model.onnx"
        tokenizer_path = model / "tokenizer.json"
        digest = hashlib.sha256(CACHE_VERSION)
        for path in (model_path, tokenizer_path):
            with path.open("rb") as artifact:
                for block in iter(lambda: artifact.read(1024 * 1024), b""):
                    digest.update(block)
        self.model_key = digest.digest()
        self.tokenizer = Tokenizer.from_file(str(tokenizer_path))
        self.tokenizer.enable_truncation(max_length=256)
        self.tokenizer.enable_padding(pad_id=1, pad_token="<pad>")
        options = ort.SessionOptions()
        options.intra_op_num_threads = 2
        options.log_severity_level = 3
        self.model = ort.InferenceSession(str(model_path), options, providers=["CPUExecutionProvider"])
        self.index = vault / ".meaning-index.npz"

    def embed(self, texts):
        tokens = self.tokenizer.encode_batch(texts)
        mask = np.array([token.attention_mask for token in tokens], dtype="int64")
        inputs = {
            "input_ids": np.array([token.ids for token in tokens], dtype="int64"),
            "attention_mask": mask,
            "token_type_ids": np.zeros_like(mask),
        }
        return mean_pool(self.model.run(["last_hidden_state"], inputs)[0], mask)

    def read_index(self):
        try:
            fd = os.open(self.index, os.O_RDONLY | os.O_NOFOLLOW)
            with os.fdopen(fd, 'rb') as index, np.load(index, allow_pickle=False) as archive:
                keys, vectors = archive["keys"], archive["vectors"]
                if vectors.shape == (len(keys), DIMENSIONS) and np.isfinite(vectors).all():
                    return dict(zip(keys, vectors))
        except (OSError, BadZipFile, KeyError, ValueError):
            pass
        return {}

    def write_index(self, keys, vectors):
        stage = self.index.with_suffix(".tmp")
        stage.unlink(missing_ok=True)
        try:
            with stage.open("xb") as file:
                np.savez(file, keys=keys, vectors=vectors)
                file.flush()
                os.fsync(file.fileno())
            stage.replace(self.index)
        finally:
            stage.unlink(missing_ok=True)

    def search(self, query, documents):
        keys = keys_for(self.model_key, documents)
        previous = self.read_index()
        current = {}
        missing = {}
        for key, doc in zip(keys, documents):
            if key in previous:
                current[key] = previous[key]
            else:
                missing[key] = "passage: " + doc["text"]
        batch = list(missing)
        for start in range(0, len(batch), 16):
            chunk = batch[start:start + 16]
            current.update(zip(chunk, self.embed([missing[key] for key in chunk])))
        if current.keys() != previous.keys():
            unique = sorted(current)
            vectors = np.array([current[key] for key in unique], dtype="float32").reshape(-1, DIMENSIONS)
            self.write_index(unique, vectors)
        if not documents:
            return []
        query_vector = self.embed(["query: " + query])[0]
        return rank([doc["id"] for doc in documents], np.array([current[key] for key in keys]), query_vector)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        if self.path != "/search":
            self.send_error(404)
            return
        try:
            self.connection.settimeout(2)
            length = int(self.headers["Content-Length"])
            if not 0 < length <= MAX_BODY:
                self.send_error(413)
                return
            request = json.loads(self.rfile.read(length))
            body = json.dumps(self.server.search(request["query"], request["documents"])).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except (ConnectionError, TimeoutError):
            return
        except (OSError, KeyError, TypeError, ValueError):
            self.send_error(503)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vault", type=Path)
    parser.add_argument("model", type=Path)
    args = parser.parse_args()
    vault = args.vault.resolve(strict=True)
    if not all((vault / leaf).is_dir() for leaf in ("matters", "finds")):
        parser.error("point to one already open vault")
    os.umask(0o077)
    lock = os.open(vault / ".meaning.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(lock, "r+") as locked:
        fcntl.flock(locked, fcntl.LOCK_EX | fcntl.LOCK_NB)
        search = Search(vault, args.model)
        socket = vault / "m.sock"
        socket.unlink(missing_ok=True)
        try:
            with UnixStreamServer(str(socket), Handler) as server:
                server.search = search.search
                server.serve_forever()
        finally:
            socket.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
