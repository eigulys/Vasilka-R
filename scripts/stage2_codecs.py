"""Generate format/seek fixtures using a local FFmpeg installation."""
import argparse
import struct
import subprocess
from pathlib import Path


CASES = {
    "pcm.wav": ["-c:a", "pcm_s24le"],
    "adpcm.wav": ["-c:a", "adpcm_ima_wav"],
    "pcm.aif": ["-c:a", "pcm_s16be", "-f", "aiff"],
    "pcm.aifc": ["-c:a", "pcm_s16le", "-f", "aiff"],
    "pcm.caf": ["-c:a", "pcm_s16le"],
    "pcm.au": ["-c:a", "pcm_s16be"],
    "pcm.snd": ["-c:a", "pcm_s16be", "-f", "au"],
    "lossless.flac": ["-c:a", "flac"],
    "lossless.fla": ["-c:a", "flac", "-f", "flac"],
    "vorbis.ogg": ["-c:a", "libvorbis"],
    "opus.ogg": ["-c:a", "libopus", "-f", "ogg"],
    "opus.opus": ["-c:a", "libopus"],
    "mpeg.mp3": ["-c:a", "libmp3lame"],
    "mpeg.mp2": ["-c:a", "mp2", "-f", "mp2"],
    "aac.aac": ["-c:a", "aac", "-f", "adts"],
    "aac.mp4": ["-c:a", "aac"],
    "aac.mp4a": ["-c:a", "aac", "-f", "mp4"],
    "aac-as-wav.wav": ["-c:a", "aac", "-f", "mp4"],
    "alac.m4a": ["-c:a", "alac"],
    "legacy.wma": ["-c:a", "wmav2", "-f", "asf"],
}


def chunk(name, data):
    return name + struct.pack("<I", len(data)) + data + b"\0" * (len(data) % 2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--ffmpeg", default="ffmpeg")
    args = parser.parse_args()
    args.directory.mkdir(parents=True, exist_ok=False)
    for name, options in CASES.items():
        target = args.directory / name
        subprocess.run(
            [args.ffmpeg, "-nostdin", "-v", "error", "-n", "-f", "lavfi", "-i",
             "aevalsrc=0.25*sin(2*PI*440*t)|0.22*sin(2*PI*659*t):s=48000:d=0.37",
             *options, str(target)], check=True)
    ogg = (args.directory / "vorbis.ogg").read_bytes()
    for tag in [0x674F, 0x6771]:
        wave_format = struct.pack("<HHIIHHH", tag, 2, 48000, 48000, 1, 16, 8) + b"\0" * 8
        data = b"WAVE" + chunk(b"fmt ", wave_format) + chunk(b"JUNK", b"x")
        data += chunk(b"data", ogg) + chunk(b"JUNK", b"trailing")
        (args.directory / f"legacy-vorbis-{tag:04x}.wav").write_bytes(chunk(b"RIFF", data))
    (args.directory / "empty.wav").touch()
    (args.directory / "corrupt.wav").write_bytes((args.directory / "pcm.wav").read_bytes()[:400])


if __name__ == "__main__":
    main()
