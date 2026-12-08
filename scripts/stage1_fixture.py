"""Generate the Stage 1 PCM24 WAV and a lossless FLAC test copy."""
import argparse
import math
from pathlib import Path
import wave

RATE = 44_100
SECONDS = 15


def fixture_pcm():
    pcm = bytearray()
    for frame in range(RATE * SECONDS):
        time = frame / RATE
        for channel in range(2):
            sample = 0.16 * math.sin(
                math.tau * (113 + 27 * channel) * time
                + 1.3 * math.sin(math.tau * 0.49 * time)
            )
            sample += 0.12 * math.sin(
                math.tau * (419 + 88 * channel) * time
                + 0.9 * math.sin(math.tau * 0.77 * time)
            )
            sample += 0.055 * math.cos(
                math.tau * (1141 + 317 * channel) * time
                + 0.5 * math.sin(math.tau * 0.29 * time)
            )
            pcm.extend(round(sample * 8_388_607).to_bytes(3, "little", signed=True))
    return pcm


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    import soundfile

    args.directory.mkdir(parents=True, exist_ok=True)
    wav = args.directory / "stage1-reference.wav"
    flac = args.directory / "stage1-reference.flac"
    with wav.open("xb") as target, wave.open(target, "wb") as stream:
        stream.setparams((2, 3, RATE, 0, "NONE", "not compressed"))
        stream.writeframes(fixture_pcm())
    marker = bytearray()
    for frame in range(14_400):
        value = round(19_660 * math.cos(math.tau * 945 * (frame - 4800) / 48_000)) \
            if 4800 <= frame < 7200 else 0
        marker.extend(value.to_bytes(2, "little", signed=True) * 2)
    with (args.directory / "stage1-clock.wav").open("xb") as target, wave.open(target, "wb") as stream:
        stream.setparams((2, 2, 48_000, 0, "NONE", "not compressed"))
        stream.writeframes(marker)

    samples, rate = soundfile.read(wav, dtype="int32")
    with flac.open("xb") as target:
        soundfile.write(target, samples, rate, format="FLAC", subtype="PCM_24")


if __name__ == "__main__":
    main()
