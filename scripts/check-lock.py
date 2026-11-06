#!/usr/bin/env python3
"""Cargo.lock の取得元が crates.io と手元のパスだけであることを確かめる（git 依存や別レジストリを拒否する）。"""
import sys
import tomllib

ALLOWED = "registry+https://github.com/rust-lang/crates.io-index"
lock = tomllib.load(open(sys.argv[1] if len(sys.argv) > 1 else "Cargo.lock", "rb"))
bad = [(p["name"], p["version"], p["source"]) for p in lock["package"] if "source" in p and p["source"] != ALLOWED]
missing = [(p["name"], p["version"]) for p in lock["package"] if "source" in p and "checksum" not in p]
for b in bad:
    print("取得元が許可されていません:", *b)
for m in missing:
    print("checksum がありません:", *m)
total = len(lock["package"])
print(f"{total} packages, registry {sum(1 for p in lock['package'] if 'source' in p)}, local {sum(1 for p in lock['package'] if 'source' not in p)}")
sys.exit(1 if bad or missing else 0)
