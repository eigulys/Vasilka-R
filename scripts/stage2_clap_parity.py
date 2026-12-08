"""Compare the Rust local CLAP adapter with the Python Vasilka reference."""
import argparse
import json
import math
import subprocess
import sys
from pathlib import Path

import soundfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python-project", type=Path, required=True)
    parser.add_argument("--model", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--exe", type=Path, default=Path("target/release/vasilka.exe"))
    parser.add_argument("--catalog", type=Path, default=Path("target/stage2-clap-parity.sqlite"))
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args()
    sys.path.insert(0, str(args.python_project.resolve()))
    from sample_manager.recognition import ClapOnnx, classify

    reference = ClapOnnx(args.model, threads=2)
    for path in args.files:
        command = [str(args.exe), "--catalog", str(args.catalog), "clap-check",
                   "--model", str(args.model), "--runtime", str(args.runtime), str(path)]
        rust = json.loads(subprocess.run(command, capture_output=True, check=True, encoding="utf-8").stdout)
        with soundfile.SoundFile(path) as audio:
            samples = audio.read(frames=audio.samplerate * 90, dtype="float32", always_2d=True)
            rate = audio.samplerate
        vector = reference.embed(samples, rate)
        scores, accepted = classify(vector, reference.prototypes)
        assert len(rust["vector"]) == len(vector)
        numerator = sum(a * b for a, b in zip(vector, rust["vector"]))
        cosine = numerator / (math.hypot(*vector) * math.hypot(*rust["vector"]))
        largest = max(abs(v - scores[k]) for k, v in rust["scores"].items())
        labels = [tag["id"] for tag in accepted]
        assert [tag for tag, _ in rust["accepted"]] == labels
        assert cosine >= 0.999 and largest < 0.001
        print(json.dumps({"file": str(path), "cosine": cosine,
                          "max_score_delta": largest, "accepted": labels}, ensure_ascii=False))


if __name__ == "__main__":
    main()
