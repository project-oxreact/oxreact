# SPDX-License-Identifier: MIT
"""Build both standalone probes with one toolchain, profile and target directory."""
import gzip
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
OUT = HERE.parents[2] / "target/aot/gates/intl"
SUFFIX = ".exe" if os.name == "nt" else ""
ENV = dict(os.environ, CARGO_TARGET_DIR=str(OUT / "target"), CARGO_BUILD_JOBS="2")
VARIANTS = ("control", "datetime")


def run(*args, timeout=30, **kw):
    return subprocess.run(args, cwd=HERE, env=ENV, check=True, text=True, encoding="utf-8",
                          timeout=timeout, stdout=subprocess.PIPE, **kw).stdout


def probe(name, js):
    return json.loads(run(OUT / (name + SUFFIX), input=js))


def sections(path):
    # Count only named initialized sections. Keep metadata, alignment and
    # other sections in a separate residual. In particular .bss isn't on disk.
    tool = os.environ.get("LLVM_SIZE", "llvm-size")
    raw = run(tool, "--format=sysv", path)
    (OUT / (path.stem + ".sections")).write_text(raw, encoding="utf-8")
    sizes = {}
    for line in raw.splitlines():
        fields = line.split()
        if len(fields) >= 2 and fields[1].isdigit() and fields[0].startswith((".", "__")):
            key = fields[0].split(",")[-1]
            sizes[key] = sizes.get(key, 0) + int(fields[1])
    code = sum(sizes.get(k, 0) for k in (".text", "__text"))
    data = sum(sizes.get(k, 0) for k in (".rodata", ".data.rel.ro", ".data", ".rdata",
                                         "__const", "__cstring", "__data"))
    if not (code and data):
        raise RuntimeError(f"Unrecognized section layout in {path}")
    blob = path.read_bytes()
    return {"file": len(blob), "text": code, "data": data,
            "other": len(blob) - code - data, "gzip9": len(gzip.compress(blob, 9, mtime=0))}


def measure():
    OUT.mkdir(parents=True, exist_ok=True)
    report = {"rustc": run("rustc", "-vV"), "platform": platform.platform(),
              "hashes": {}, "licenses": {}}
    for name in VARIANTS:
        flags = ["--locked", "--offline", "--no-default-features"]
        if name != "control":
            flags.extend(["--features", name])
        meta = json.loads(run("cargo", "metadata", "--format-version", "1", *flags))
        report["licenses"][name] = {p["name"] + "@" + p["version"]: p["license"] for p in meta["packages"]}
        run("cargo", "build", "-j2", "--release", *flags, timeout=300)
        path = OUT / (name + SUFFIX)
        shutil.copy2(OUT / "target/release" / ("oxreact-intl-probe" + SUFFIX), path)
        result = probe(name, 'JSON.stringify([typeof Intl.DateTimeFormat,Intl.NumberFormat("de-DE").format(1234)])')
        if result != ["function" if name == "datetime" else "undefined", "1.234"]:
            raise RuntimeError(f"wrong {name} probe {result}")
        report["hashes"][name] = hashlib.sha256(path.read_bytes()).hexdigest()
        report[name] = sections(path)
    report["delta"] = {k: v - report["control"][k] for k, v in report["datetime"].items()}
    (OUT / "size.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print({key: report[key] for key in (*VARIANTS, "delta")})


if __name__ == "__main__":
    measure()
