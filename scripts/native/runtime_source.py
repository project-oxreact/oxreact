# SPDX-License-Identifier: MIT
"""Build or check the versioned native runtime source asset on a release runner."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[2]
DOM = Path("packages/@strange-quark/dom")
STYLO = Path("vendor/stylo/properties")
PROPERTIES = ("properties.rs", "css-properties.json", "css-properties.html")
INPUTS = (
    ".cargo/config.toml", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
    "LICENSE", "NOTICE", "THIRD_PARTY_NOTICES.txt", "crates",
    *(str(DOM / f) for f in ("package.json", "tsconfig.json", "src", "linux-menu")),
    ":(exclude,glob)crates/*/tests/**", ":(exclude,glob)crates/*/tools/**",
)


def run(args, **kwargs):
    return subprocess.run(args, check=True, timeout=300, **kwargs)


def git(*args):
    return run(["git", "-C", ROOT, *args], stdout=subprocess.PIPE).stdout


def json_file(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8", newline="\n")


def generate_properties(source, directory):
    directory.mkdir(parents=True)
    run([sys.executable, source / STYLO / "build.py", "servo", "style-crate"],
        env={**os.environ, "OUT_DIR": str(directory), "PYTHONDONTWRITEBYTECODE": "1"})


def compile_dom(source, directory, typescript_version):
    compiler = ROOT / "node_modules/typescript"
    if json.loads((compiler / "package.json").read_text())["version"] != typescript_version:
        raise ValueError(f"runtime source requires TypeScript {typescript_version}. Run npm ci.")
    run(["node", compiler / "bin/tsc", "-p", source / DOM, "--outDir", directory,
         "--declaration", "false"])


def extract(archive, directory):
    # Each entry in this source distribution is a directory or a regular
    # file. Reject links as well as special entries before extracting.
    with tarfile.open(archive) as tar:
        for member in tar:
            if not (member.isdir() or member.isreg()):
                raise ValueError(f"unexpected archive entry: {member.name}")
            tar.extract(member, directory, filter="data")


def pack(source, archive):
    # Set every header field that can depend on the checkout, umask or clock.
    with archive.open("wb") as raw, gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=0) as zipped:
        with tarfile.open(fileobj=zipped, mode="w|", format=tarfile.USTAR_FORMAT) as tar:
            for file in [source, *sorted(source.rglob("*"))]:
                entry = tar.gettarinfo(file, str(file.relative_to(source.parent)))
                entry.uid = entry.gid = entry.mtime = 0
                entry.uname = entry.gname = ""
                entry.mode = 0o755 if file.is_dir() or file.stat().st_mode & 0o111 else 0o644
                if file.is_dir():
                    tar.addfile(entry)
                else:
                    with file.open("rb") as stream:
                        tar.addfile(entry, stream)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def build(revision, destination):
    commit = git("rev-parse", "--verify", revision + "^{commit}").decode().strip()
    version = json.loads(git("show", commit + ":packages/strange-quark/package.json"))["version"]
    lock = json.loads(git("show", commit + ":package-lock.json"))
    workspace = tomllib.loads(git("show", commit + ":Cargo.toml").decode())
    vendors = [patch["path"] for patch in workspace["patch"]["crates-io"].values()]
    typescript = lock["packages"]["node_modules/typescript"]["version"]
    name = f"squark-runtime-source-{version}"
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination) as workdir:
        work = Path(workdir)
        inputs = work / "inputs.tar"
        source = work / name
        run(["git", "-C", ROOT, "archive", "--format=tar", "-o", inputs, commit, "--", *INPUTS, *vendors])
        extract(inputs, source)
        # Cargo validates explicitly registered targets when it resolves a
        # path dependency, even when it only builds the library.
        for manifest in (source / "crates").glob("*/Cargo.toml"):
            for test in tomllib.loads(manifest.read_text(encoding="utf-8")).get("test", []):
                path = manifest.parent / test.get("path", f"tests/{test['name']}.rs")
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(git("show", f"{commit}:{path.relative_to(source).as_posix()}"))
        json_file(source / "squark-runtime-source.json", {
            "format": 1, "version": version, "commit": commit, "typescript": typescript,
        })
        compile_dom(source, source / DOM / "dist", typescript)
        # The generator also writes documentation above OUT_DIR. Give it a
        # Cargo-shaped scratch directory outside the source being archived.
        generated = work / "generator/debug/build/stylo/out"
        generate_properties(source, generated)
        target = source / STYLO / "pregenerated"
        target.mkdir()
        for filename in PROPERTIES:
            shutil.copyfile(generated / filename, target / filename)
        archive = work / (name + ".tar.gz")
        pack(source, archive)
        digest = sha256(archive)
        checksum = work / (archive.name + ".sha256")
        checksum.write_text(f"{digest}  {archive.name}\n", encoding="utf-8", newline="\n")
        descriptor = work / "runtime-source.json"
        json_file(descriptor, {
            "format": 1, "version": version,
            "url": f"https://github.com/project-strange-quark/strange-quark/releases/download/v{version}/{archive.name}",
            "size": archive.stat().st_size, "sha256": digest,
        })
        size = archive.stat().st_size
        for file in (archive, checksum, descriptor):
            file.replace(destination / file.name)
        print(f"{archive.name}  {size:,} bytes  SHA-256 {digest}")


def check(archive, cli=None):
    with tempfile.TemporaryDirectory() as workdir:
        work = Path(workdir)
        extracted = work / "extracted"
        extract(archive, extracted)
        source, = extracted.iterdir()
        manifest = json.loads((source / "squark-runtime-source.json").read_text())
        if manifest["format"] != 1 or source.name != f"squark-runtime-source-{manifest['version']}":
            raise ValueError("runtime source format or version mismatch")
        generated = work / "generator/debug/build/stylo/out"
        generate_properties(source, generated)
        for filename in PROPERTIES:
            if (generated / filename).read_bytes() != (source / STYLO / "pregenerated" / filename).read_bytes():
                raise ValueError(f"stale pregenerated Stylo file: {filename}")
        expected = work / "dom"
        compile_dom(source, expected, manifest["typescript"])
        actual = source / DOM / "dist"
        expected_files = {p.relative_to(expected) for p in expected.rglob("*.js")}
        actual_files = {p.relative_to(actual) for p in actual.rglob("*") if p.is_file()}
        if actual_files != expected_files:
            raise ValueError("compiled DOM file list differs from source")
        for file in sorted(expected_files):
            if (actual / file).read_bytes() != (expected / file).read_bytes():
                raise ValueError(f"stale compiled DOM module: {file}")
        print(f"Checked {len(expected_files)} DOM modules and {len(PROPERTIES)} Stylo outputs in {archive.name}.")
        if cli:
            build_app(cli, source, work / "app")


def build_app(cli, source, app):
    native = app / "native"
    (native / "src").mkdir(parents=True)
    (app / "web").mkdir()
    (app / "web/index.html").write_text("<!doctype html><title>Native source check</title>")
    json_file(app / "squark.config.json", {
        "name": "source-check", "build": {"distDir": "web"},
        "native": {"crate": "native", "modules": ["sample"], "squarkSource": str(source)},
    })
    (native / "Cargo.toml").write_text(
        '[package]\nname = "source-check-native"\nversion = "0.1.0"\nedition = "2024"\n'
        '[dependencies]\nsquark-native = { path = '
        + json.dumps(str(source / "crates/squark-native")) + ' }\n', encoding="utf-8")
    (native / "src/lib.rs").write_text(
        'use squark_native::{export, handlers, Module};\n'
        '#[export] fn echo(value: String) -> String { value }\n'
        'pub fn modules() -> Vec<Module> { vec![Module::new("sample").commands(handlers![echo])] }\n',
        encoding="utf-8")
    env = os.environ.copy()
    for key in ("SQUARK_SOURCE_DIR", "SQUARK_RUNTIME_BIN", "SQUARK_BIN"):
        env.pop(key, None)
    env["PYTHON3"] = str(app / "no-stylo-python")
    subprocess.run([cli, "build", "--no-installer", "--skip-app-build"], cwd=app, env=env, check=True, timeout=5400)
    print("Built the native-module app using the extracted runtime source.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", default="HEAD", help="release commit or tag")
    parser.add_argument("--out-dir", type=Path, default=ROOT / "target/native-source")
    parser.add_argument("--check", metavar="ARCHIVE", type=Path, help="regenerate and compare the archived inputs")
    parser.add_argument("--build-app", type=Path, metavar="SQUARK", help="also compile a module app using the extracted source")
    args = parser.parse_args()
    if args.build_app and not args.check:
        parser.error("--build-app requires --check")
    if args.check:
        check(args.check.resolve(), args.build_app.resolve() if args.build_app else None)
    else:
        build(args.revision, args.out_dir.resolve())
