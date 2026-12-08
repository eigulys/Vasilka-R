"""Verify process termination, resumed work and unreadable-folder handling on Windows."""
import argparse
import csv
import json
import shutil
import sqlite3
import subprocess
import time
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=Path("target/release/vasilka.exe"))
    parser.add_argument("--work", type=Path, default=Path("target/stage2-recovery"))
    parser.add_argument("--fixture", type=Path, default=Path("target/stage1-reference.wav"))
    args = parser.parse_args()
    work = args.work.resolve()
    root = work / "library"
    protected = root / "protected"
    protected.mkdir(parents=True, exist_ok=False)
    shutil.copyfile(args.fixture, protected / "baseline.wav")
    database = work / "catalog.sqlite"
    cli = [str(args.exe), "--catalog", str(database)]
    index = cli + ["index", str(root), "--workers", "1"]
    subprocess.run(index, capture_output=True, check=True)
    subprocess.run(cli + ["tag", "1", "add", "keep"], capture_output=True, check=True)

    for i in range(24):
        shutil.copyfile(args.fixture, root / f"resume-{i:02d}.wav")
    with sqlite3.connect(database.as_uri() + "?mode=ro", uri=True) as db:
        with subprocess.Popen(index + ["--io-timeout", "0"], stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL) as running:
            limit = time.monotonic() + 60
            try:
                while time.monotonic() < limit and running.poll() is None:
                    ready = db.execute("SELECT count(*) FROM jobs WHERE stage='decode' AND state='ready'").fetchone()[0]
                    in_flight = db.execute("SELECT count(*) FROM jobs WHERE state='running'").fetchone()[0]
                    if ready > 1 and in_flight:
                        break
                    time.sleep(0.01)
                else:
                    raise RuntimeError("did not observe published and in-flight work together")
            finally:
                if running.poll() is None:
                    running.kill()
                    running.wait()
        resumed = json.loads(subprocess.run(index, capture_output=True, check=True, encoding="utf-8").stdout)
        assert resumed["discovered"] == 25 and 0 < resumed["decoded"] < 24
        assert db.execute("SELECT count(*) FROM assets").fetchone()[0] == 25
        assert db.execute("SELECT count(*) FROM jobs WHERE state='running'").fetchone()[0] == 0
        assert db.execute("SELECT count(*) FROM asset_tags WHERE asset_id=1 AND tag_id='keep'").fetchone()[0] == 1
        print(json.dumps({"interrupted": {"ready": ready, "in_flight": in_flight}, "resumed": resumed}))

        sid = next(csv.reader([subprocess.check_output(
            ["whoami", "/user", "/fo", "csv", "/nh"], text=True).strip()]))[1]
        assert protected.resolve().is_relative_to(work)
        subprocess.run(["icacls", str(protected), "/deny", f"*{sid}:(OI)(CI)(RX)"], capture_output=True, check=True)
        try:
            try:
                list(protected.iterdir())
            except PermissionError:
                pass
            else:
                raise RuntimeError("ACL change did not prevent directory enumeration")
            denied = subprocess.run(index, capture_output=True, encoding="utf-8")
            report = json.loads(denied.stdout)
            print(json.dumps({"unreadable": report}))
            assert denied.returncode != 0 and not report["complete_walk"] and report["marked_missing"] == 0
            assert db.execute("SELECT count(*) FROM library_assets WHERE missing=1").fetchone()[0] == 0
        finally:
            subprocess.run(["icacls", str(protected), "/remove:d", f"*{sid}"], capture_output=True, check=True)
        restored = json.loads(subprocess.run(index, capture_output=True, check=True, encoding="utf-8").stdout)
        assert restored["discovered"] == 25 and restored["decoded"] == 0 and restored["file_hashes"] == 0
        print(json.dumps({"restored": restored}))


if __name__ == "__main__":
    main()
