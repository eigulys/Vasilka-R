"""Generate redistributable short audio libraries for the catalog gates."""
import argparse
import math
import struct
import wave
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--count", type=int, default=128)
    parser.add_argument("--start", type=int, default=0)
    parser.add_argument("--frames", type=int, default=96)
    options = parser.parse_args()
    if options.count < options.start or options.frames < 1:
        parser.error("require count >= start and at least one frame")
    for index in range(options.start, options.count):
        subfolder = options.directory / f"Įrašai-{index // 500:04d}"
        subfolder.mkdir(parents=True, exist_ok=True)
        name = f"kick-{index:06d}.wav" if index % 4 == 0 else f"tone-{index:06d}.wav"
        frequency = 110 * 2 ** ((index % 24) / 12)
        samples = (int(12000 * math.sin(math.tau * frequency * i / 16000))
                   for i in range(options.frames))
        with (subfolder / name).open("xb") as target, wave.open(target, "wb") as stream:
            stream.setparams((1, 2, 16000, options.frames, "NONE", "not compressed"))
            stream.writeframes(struct.pack(f"<{options.frames}h", *samples))


if __name__ == "__main__":
    main()
