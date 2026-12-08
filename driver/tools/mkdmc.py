#!/usr/bin/env python3
"""Synthesize the v1 DPCM drum bank as 1-bit delta-modulated .dmc files.

DPCM on the 2A03 is a 7-bit counter driven by a 1-bit delta stream: each
bit nudges the DAC ±2. We render a float waveform, then greedily track it
with the counter. Samples are padded to the 16n+1 byte length rule.

  kick.dmc   pitch-dropping sine with a click transient, ~90 ms
  snare.dmc  filtered noise burst with a short body, ~110 ms
  hat.dmc    very short bright noise tick (reserved; hats stay on NOI in v1)

Rate index 15 = 33144 Hz on NTSC. Lower rates make longer, darker samples
for the same byte count; the bank uses 15 for kick/snare so the transient
survives, and the driver's DPCM table carries the rate per sample.
"""
import math, random, sys, os

RATES = [4181.71, 4709.93, 5264.04, 5593.04, 6257.95, 7046.35, 7919.35, 8363.42,
         9419.86, 11186.1, 12604.0, 13982.6, 16884.6, 21306.8, 24858.0, 33143.9]

def encode(wave):
    """wave: list of floats in [-1,1]. Returns (bytes, initial_dac)."""
    dac = 64
    bits = []
    for x in wave:
        target = 64 + x * 60
        if target > dac and dac < 126:
            dac += 2; bits.append(1)
        elif dac > 1:
            dac -= 2; bits.append(0)
        else:
            bits.append(1)
    # pad to 16n+1 bytes
    nbytes = (len(bits) + 7) // 8
    nbytes = ((nbytes - 1 + 15) // 16) * 16 + 1
    bits += [1 if (i % 2) else 0 for i in range(nbytes * 8 - len(bits))]  # silence: toggle
    out = bytearray()
    for i in range(0, len(bits), 8):
        b = 0
        for j in range(8):
            b |= bits[i + j] << j   # LSB first
        out.append(b)
    return bytes(out)

def kick(sr):
    n = int(sr * 0.09)
    w = []
    ph = 0.0
    for i in range(n):
        t = i / sr
        f = 40 + 180 * math.exp(-t * 35)
        ph += 2 * math.pi * f / sr
        env = math.exp(-t * 22)
        click = math.exp(-t * 600) * 0.6
        w.append(max(-1, min(1, (math.sin(ph) * env + click))))
    return w

def snare(sr, seed=7):
    rnd = random.Random(seed)
    n = int(sr * 0.11)
    w = []
    ph = 0.0
    lp = 0.0
    for i in range(n):
        t = i / sr
        noise = rnd.uniform(-1, 1)
        lp += (noise - lp) * 0.6            # tame the very top
        ph += 2 * math.pi * 185 / sr
        body = math.sin(ph) * math.exp(-t * 60) * 0.5
        env = math.exp(-t * 28)
        w.append(max(-1, min(1, lp * env * 0.9 + body)))
    return w

def hat(sr, seed=3):
    rnd = random.Random(seed)
    n = int(sr * 0.03)
    w = []
    hp_prev = 0.0; prev = 0.0
    for i in range(n):
        t = i / sr
        x = rnd.uniform(-1, 1)
        hp = x - prev + 0.7 * hp_prev; prev = x; hp_prev = hp
        w.append(max(-1, min(1, hp * math.exp(-t * 120))))
    return w

def main(outdir):
    sr = RATES[15]
    bank = [("kick", kick(sr)), ("snare", snare(sr)), ("hat", hat(sr))]
    for name, wave in bank:
        data = encode(wave)
        with open(os.path.join(outdir, name + ".dmc"), "wb") as f:
            f.write(data)
        print(f"{name}.dmc: {len(data)} bytes ({len(wave)/sr*1000:.0f} ms @ rate 15)")

if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "samples")
