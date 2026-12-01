#!/usr/bin/env python3
# gna -- a notification daemon for the desktop
#
# SPDX-License-Identifier: MIT
# Copyright © Josep Bigorra <jjbigorra@gmail.com>
#
# The two sounds Gná ships, generated rather than sampled so they are small,
# reproducible and licence-free.  Run it from the checkout:
#
#   scripts/generate-sounds.py
#
# Writing them again writes the same bytes: there is no randomness here, which
# is what lets a package verify its copy against the one in the repository.
#
# Both are deliberately quiet and short.  A notification sound is an
# interruption already; it does not also need to be loud or long.

import math
import pathlib
import struct
import wave

RATE = 22050


def envelope(index: int, length: int, attack: float = 0.012, decay: float = 5.0) -> float:
    """A short attack and an exponential tail: a struck thing, not a switch."""
    seconds = index / RATE
    attack_gain = min(1.0, seconds / attack) if attack > 0 else 1.0
    return attack_gain * math.exp(-decay * seconds) * (1.0 - index / length)


def chime() -> list[float]:
    """Two rising notes: a soft 'you have something'."""
    length = int(RATE * 0.55)
    samples = [0.0] * length
    notes = [(1318.51, 0.0), (1975.53, 0.14)]

    for frequency, start in notes:
        begin = int(start * RATE)
        for index in range(begin, length):
            local = index - begin
            gain = envelope(local, length - begin, decay=7.0) * 0.32
            phase = 2.0 * math.pi * frequency * (local / RATE)
            # A little second harmonic gives it a body without making it shrill.
            samples[index] += gain * (math.sin(phase) + 0.18 * math.sin(2.0 * phase))

    return samples


def bell() -> list[float]:
    """One strike, inharmonic partials: a bell rather than a tone."""
    length = int(RATE * 0.9)
    samples = [0.0] * length
    partials = [(880.0, 1.0), (880.0 * 2.76, 0.42), (880.0 * 5.40, 0.18), (880.0 * 8.93, 0.07)]

    for frequency, weight in partials:
        decay = 3.0 + weight * 2.0
        for index in range(length):
            gain = envelope(index, length, decay=decay) * 0.30 * weight
            samples[index] += gain * math.sin(2.0 * math.pi * frequency * (index / RATE))

    return samples


def write(path: pathlib.Path, samples: list[float]) -> None:
    peak = max(abs(sample) for sample in samples) or 1.0
    # 0.45 of full scale: audible on a laptop at half volume, not a klaxon.
    scale = 0.45 / peak
    frames = b"".join(
        struct.pack("<h", int(max(-1.0, min(1.0, sample * scale)) * 32767)) for sample in samples
    )

    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as output:
        output.setnchannels(1)
        output.setsampwidth(2)
        output.setframerate(RATE)
        output.writeframes(frames)

    print(f"{path}: {len(frames)} bytes, {len(samples) / RATE:.2f}s")


if __name__ == "__main__":
    root = pathlib.Path(__file__).resolve().parent.parent / "assets" / "sounds"

    write(root / "chime.wav", chime())
    write(root / "bell.wav", bell())
