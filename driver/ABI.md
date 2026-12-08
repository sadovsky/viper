# Driver ABI

This describes ABI v3, the version the driver in this folder implements.

The contract between this driver and viper's NSF emitter. viper reads
`driver.bin` (position-fixed at `$8000`) and `driver.sym` (ld65 VICE label
format, `al <hex> .<name>`), appends song data at `song_table`, and writes
the NSF header pointing at `driver_init` / `driver_play`. Bump
`DRIVER_ABI_VERSION` in `driver.s` whenever anything below changes.

## Exported symbols

| symbol | meaning |
|---|---|
| `driver_init` | NSF INIT. A = song index (0-based). Resets the APU and loads the song. |
| `driver_play` | NSF PLAY. Call once per NTSC frame (60.0988 Hz). |
| `song_table` | End of driver code. Emitter places `N` little-endian word pointers to song headers here, followed by all song data. |
| `period_table_lo` / `_hi` | 96-entry NTSC period table, note index 0 = MIDI 24. Informational. |
| `DRIVER_ABI_VERSION` | Constant, currently 3. viper picks the header layout from it and refuses a version it doesn't know. |

## Memory the driver owns

- Zero page `$E0–$FF`
- RAM `$0300–$03FF`
- Code and data from `$8000`. DPCM samples must sit at `$C000–$FFFF`, 64-byte aligned, length `16n+1` bytes.

## Song header

```
+0  speed lo      8.8 fixed frames per row, fraction byte
+1  speed hi      integer byte; must be >= 1
+2  rows_per_pattern   (viper: 16)
+3  order_len          number of order entries (word)
+5  loop_pos           order index to jump to after the last entry (word)
+7  instrument table pointer (word)
+9  DPCM sample table pointer (word)
+11 order list: order_len entries × 5 words = stream pointers for PU1 PU2 TRI NOI DPCM
```

In v1 and v2 `order_len` and `loop_pos` were single bytes and the order
list started at `+9`; viper still writes that layout for a driver that
declares v1 or v2.

Frames per row for BPM `b` at 16th-note rows: `900 / b` (60 fps × 60 s / (b × 4)).
The driver accumulates the fraction, so 220 BPM (4.09 frames/row) stays
exact on average with rows landing on 4- and 5-frame boundaries.

## Instrument table

4 bytes per instrument: `duty, env_lo, env_hi, 0`. `duty` is 0–3 for the
pulses (12.5/25/50/75 %), bit 0 = noise mode for NOI, `$FF` = leave the
channel's current duty alone. `env` = 0 means "no envelope, constant 15".

## Envelope

```
len, loop, release, v0, v1, ... v(len-1)
```

Values are 0–15 volumes, one per frame. At the end of the sequence the
index jumps to `loop` unless `loop = $FF` (hold last value) or the note
has been released. `OFF` jumps to `release` and sets the released flag;
`release = $FF` means OFF gates the channel off immediately. Make the
last value 0 when a release segment exists.

TRI ignores volume except zero-vs-nonzero (linear counter on/off).

## DPCM sample table

4 bytes per sample: `$4010 value (rate | loop bit), $4012 value (addr >> 6),
$4013 value (len >> 4), 0`.

## Channel streams

Each order entry points at five byte streams, one per channel. A stream
is a sequence of rows; every row ends with a `ROW_END` byte. Effect state
(retrig, vibrato, arpeggio, slide, duty, volume, instrument) persists
across rows and patterns until changed.

| byte | operands | meaning |
|---|---|---|
| `$00–$5F` | — | `NOTE n`. Pulses/TRI: period-table index (MIDI − 24; TRI adds 12). NOI: period index 0–15. DPCM: sample index. Implies key-on unless a slide is active. |
| `$60` | — | `OFF`. Release (or gate off). DPCM: stop sample. |
| `$61 vv` | volume 0–15 | Channel volume; output = env × vol / 16. |
| `$62 dd` | 0–3 | Duty (pulse) / mode bit (noise). |
| `$63 ii` | index | Select instrument (loads duty unless `$FF`, and envelope). |
| `$64 rr` | frames | Retrigger every `rr` frames; 0 = off. |
| `$65 ss` | period units/frame | Portamento speed; 0 = off. While nonzero, a `NOTE` on a sounding channel slides to it instead of retriggering. |
| `$66 dr` | depth (hi nibble), rate (lo nibble) | Vibrato; `$00` = off. Depth is in period units (≈ ±14 max). |
| `$67 xy` | semitones | Arpeggio root, +x, +y cycling per frame; `$00` = off. |
| `$68` | — | Envelope reset without retrigger. |
| `$69 lo hi` | 8.8 frames/row | Set the row clock from this row on (mid-song tempo change). Song-global; emit it on one channel only. |
| `$80–$BF` | — | `ROW_END`. Low 6 bits = number of empty rows that follow. |
| `$6A–$7F`, `$C0–$FF` | — | Reserved. |

Streams are not terminated: the driver reads exactly `rows_per_pattern`
rows per order entry, so the total of `1 + skip` over a stream must equal
`rows_per_pattern`.

## Register write policy

Per frame, per channel: `$4000/$4004/$400C` (duty+volume), `$4002/$4006/$400A`
(period lo) always; `$4003/$4007/$400B` only on trigger or when the high
byte changes (a rewrite resets the pulse phase). `$4008` is `$FF` while
TRI sounds and `$00` when silent. DPCM writes `$4010/$4012/$4013`, then
`$4015 = $0F` and `$4015 = $1F`, on trigger only. Init writes `$4015 = $0F`,
`$4001/$4005 = $08`, `$4017 = $40`.

## ABI v2

- `$69` sets the row clock mid-song, so a song can change tempo. viper
  emits it from a `.vip`'s `@tempo` map. v1 data is valid v2 data.

## ABI v3

- `order_len` and `loop_pos` widen to 16 bits (see the song header above),
  so a song can have more than 255 order entries. Songs imported on a fine
  grid (`grid=96`) need this.

## Envelope semantics (all versions)

While a note is held the index advances to the **release point** and then
returns to the loop point; it only walks into the release segment once
`OFF` has been seen. Before this was fixed the driver ran a held note
through its release values and looped from the end of the array, so every
sustained note flickered to silence and back a few times a second — most
audible on bass and rhythm parts, which hold notes longest.

## Changes within ABI v1

- Order-list lookup uses 16-bit arithmetic. Before this, `order_pos × 10`
  overflowed a byte at entry 26 and every long song held one note from
  bar 26 to the end. Data formats are unchanged.

## Size

`driver.bin` is currently 1695 bytes, including the 208-byte period and
vibrato tables. `make size` reports it against a 1 KB target, which is a
goal for the driver, not a constraint on the NSF (a 32 KB image has room
to spare).
