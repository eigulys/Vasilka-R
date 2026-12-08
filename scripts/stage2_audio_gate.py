"""Exercise the Realtek/WASAPI playback gate under live catalog activity."""
import argparse
import json
import shutil
import subprocess
import time
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=Path("target/release/vasilka.exe"))
    parser.add_argument("--output", type=Path, default=Path("target/stage2-audio-gate"))
    parser.add_argument("--seconds", type=int, default=3600)
    parser.add_argument("--checks-only", action="store_true", help="Run the final-build pilot, switch, onset and marker checks")
    parser.add_argument("--after", type=Path, help="Wait for the other gate's workload.jsonl to finish before starting audio")
    options = parser.parse_args()
    if options.after:
        deadline = time.monotonic() + 4500
        while time.monotonic() < deadline:
            if options.after.exists() and '"audio_exit"' in options.after.read_text(encoding="utf-8"):
                break
            time.sleep(20)
        else:
            raise RuntimeError("previous audio gate did not finish")
    options.output.mkdir(parents=True, exist_ok=False)
    executable = options.output / options.exe.name
    shutil.copyfile(options.exe, executable)
    waveform = Path("target/stage1-reference.wav")
    compressed = Path("target/stage1-reference.flac")
    actual = Path("User/Sample/bassline 2.wav")
    library = options.output / "library"
    library.mkdir()
    for i in range(8):
        source = waveform if i % 2 == 0 else compressed
        shutil.copyfile(source, library / f"reference-{i}{source.suffix}")
    shutil.copyfile(actual, library / actual.name)
    database = [str(executable), "--catalog", str(options.output / "catalog.sqlite")]
    indexing = database + ["index", str(library), "--workers", "2"]
    query = database + ["similar", str(library / actual.name), "--limit", "3"]
    background = subprocess.BELOW_NORMAL_PRIORITY_CLASS | subprocess.CREATE_NO_WINDOW
    with (options.output / "workload.jsonl").open("w", encoding="utf-8", buffering=1) as log:
        initial = subprocess.run(indexing, capture_output=True, text=True, creationflags=background, check=True)
        print(initial.stdout.strip(), file=log)
        transport = [str(executable), "transport-check", str(waveform), "--alternate", str(compressed),
                     "--seconds", str(options.seconds), "--start-frame", "44100", "--end-frame", "661500",
                     "--gain-db", "-30", "--loopback", "--process-loopback", "--loopback-buffer-frames",
                     "24000", "--load", "--no-cache"]
        original = [str(executable), "play", str(actual), "--rate", "48000", "--gain-db", "-24", "--compare-modes"]
        phases = [("transport", transport), ("original", original)]
        if options.checks_only:
            session = [str(executable), "transport-check", str(waveform)]
            short = ["--seconds", "1", "--mute", "--load"]
            onset = short + ["--start-frame", "44100", "--end-frame", "48510",
                             "--switches", "59", "--fixed-start", "--idle-between"]
            phases.extend([
                ("switches", session + short + ["--alternate", str(compressed), "--switches", "1000"]),
                ("device-reopen", session + short + ["--inject-device-loss"]),
                ("cached-start", session + onset),
                ("uncached-start", session + onset + ["--no-cache"]),
                ("flac-start", [str(executable), "transport-check", str(compressed), *onset, "--no-cache"]),
                ("marker", [str(executable), "play", "target/stage1-clock.wav", "--rate", "48000",
                            "--gain-db", "-30", "--loopback", "--playhead-marker-frame", "4800"]),
            ])
        codes = []
        for name, audio in phases:
            with (options.output / f"{name}.log").open("w", encoding="utf-8") as playback:
                process = subprocess.Popen(audio, stdout=playback, stderr=subprocess.STDOUT,
                                           creationflags=subprocess.CREATE_NO_WINDOW)
                try:
                    while process.poll() is None:
                        with subprocess.Popen(indexing + ["--force"], stdout=subprocess.PIPE,
                                              stderr=subprocess.PIPE, text=True, creationflags=background) as scan:
                            while scan.poll() is None and process.poll() is None:
                                result = subprocess.run(query, capture_output=True, text=True, creationflags=background)
                                details = json.loads(result.stdout) if result.returncode == 0 else {}
                                print(json.dumps({"analysis_running": True, "query_exit": result.returncode,
                                                  "matches": len(details.get("matches", [])), "phase": name}), file=log)
                                time.sleep(0.35)
                            stdout, stderr = scan.communicate()
                            print(json.dumps({"index_exit": scan.returncode, "index": stdout.strip(),
                                              "stderr": stderr.strip(), "phase": name}), file=log)
                    codes.append(process.wait())
                finally:
                    if process.poll() is None:
                        process.terminate()
                        process.wait()
        print(json.dumps({"audio_exit": codes}), file=log)
    raise SystemExit(any(codes))


if __name__ == "__main__":
    main()
