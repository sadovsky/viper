# viper

**A chiptune tracker for your terminal, with vim keys, that makes real NES music.**

![viper playing projects/quiet_signal.vip: the tracker grid on the left, and on the right a pixel-art viper flicking its tongue on a drum hit while three notes jump with the melody](docs/img/screenshot.png)

▶ **[Watch a 50-second demo with sound](https://manvsmidi.com/projects/viper/)**: the visualizers, themes, a `:gen` preview and the instrument editor, with the song playing through the emulated NES chip.

viper lets you write music for the Nintendo Entertainment System's sound chip
in a grid of notes, and you edit that grid the way you'd edit text in vim. It
plays your song as you write it. When you're done, it can turn the song into a
real NES music file (an NSF) that plays in any NSF player or emulator.

New to trackers? A tracker is a music editor where time runs **down** the
screen and each column is one instrument. Every row is a step, like a line in
a drum machine. The NES has five sound channels, so viper has five columns:

| column | channel  | good for                  |
|--------|----------|---------------------------|
| `PU1`  | pulse 1  | lead melody               |
| `PU2`  | pulse 2  | harmony, arpeggios        |
| `TRI`  | triangle | bass                      |
| `NOI`  | noise    | hi-hats, snares, kicks    |
| `DPCM` | samples  | sampled drums             |

## Install

You need [Rust](https://rustup.rs) 1.80 or newer. On Linux you also need the
ALSA development headers so viper can play sound:

```sh
sudo apt install libasound2-dev     # Debian / Ubuntu
sudo dnf install alsa-lib-devel     # Fedora
```

Then:

```sh
git clone https://github.com/sadovsky/viper.git
cd viper
cargo run --release                 # try it out
cargo install --path .              # or install `viper` on your PATH
```

### The windowed app

viper also comes as a desktop app for Windows, macOS and Linux. It is the same
editor with the same keys, plus a menu bar, mouse clicks, the scroll wheel,
native open and save dialogs, and drag and drop: drop a `.vip` to open it, or
a PNG or `.nes` to load its sprites. It needs Rust 1.95 or newer:

```sh
cargo run --release --features gui --bin viper-gui
cargo run --release --features gui --bin viper-gui -- projects/quiet_signal.vip
```

![The windowed app: a File, Edit, Play, View and Help menu bar above the same tracker grid and sprite visualizer](docs/img/gui.png)

The file shortcuts are the usual ones: Ctrl+N, Ctrl+O, Ctrl+S and Ctrl+Shift+S
(⌘ on a Mac). Ctrl+plus and Ctrl+minus, or Ctrl and the scroll wheel, change
the text size. Everything else is the keyboard you'd use in the terminal.

## Your first five minutes

viper starts with a demo song loaded: an Am–F–G–Am progression with a lead,
an arpeggio, a bass line and drums.

1. Press any key to close the splash screen.
2. Press <kbd>space</kbd> to play. Press it again to stop.
3. Move around with the arrow keys, or `h` `j` `k` `l` (left, down, up, right).
4. Press `i` to start entering notes. The bottom row of your keyboard is now a
   piano. Press <kbd>Esc</kbd> to go back to moving around.

   ```
    z  s  x  d  c  v  g  b  h  n  j  m  ,  l  .  ;  /
    C  C# D  D# E  F  F# G  G# A  A# B  C  C# D  D# E
   ```

5. Made a mess? `u` undoes, `Ctrl-r` redoes.
6. Type `:viz` and press Enter to open the visualizer.
7. Save with `:w mysong.vip`. Quit with `:q`.

Press `?` (or `F1`) at any time for the built-in help screen.

Then try the song in the screenshot above:

```sh
viper projects/quiet_signal.vip     # then type :viz sprites and press space
```

More songs to open live in [`projects/`](projects/).

## Editing like vim

If you know vim, most of what your fingers already do works. Counts, operators
and text objects all apply to the note grid, where a *bar* and a *phrase* play
the role of words and paragraphs:

| what                                | keys                                  |
|-------------------------------------|---------------------------------------|
| move (with counts: `4j` = down 4)   | `h j k l` or arrows                   |
| next / previous bar                 | `w` / `b`                             |
| next / previous phrase              | `}` / `{`                             |
| first / last channel                | `0` / `$`                             |
| top / bottom of the phrase          | `g` / `G`                             |
| delete a row / bar / phrase         | `dd` / `dab` / `dip`                  |
| delete a whole channel column       | `div`                                 |
| change (delete, then insert)        | `cc` / `cab` / `cip` / `civ`          |
| replace one note                    | `r` then a piano key                  |
| yank and paste                      | `y{motion}`, then `p` or `P`          |
| visual block / visual rows          | `v` / `V`, move, then `d` `y` `c` `x` |
| repeat the last edit                | `.`                                   |
| undo / redo                         | `u` / `Ctrl-r`                        |
| record / replay a macro             | `q<letter>` … `q`, then `@<letter>`   |
| save / open                         | `:w path` / `:e path`                 |
| quit                                | `:q`, `ZZ` or `Ctrl-q`                |

A few things vim doesn't have:

| what                                | keys                                  |
|-------------------------------------|---------------------------------------|
| play / stop                         | <kbd>space</kbd>                      |
| edit the current instrument         | `F2` or `:inst`                       |
| previous / next instrument          | `[` / `]`                             |
| compare two phrases                 | `:diff 03`, then `:diff off`          |
| switch visualizer                   | `:viz bars` (or `scope`, `grid`, `orbit`, `sprites`) |
| change colour theme                 | `:set theme=nes` / `:set theme=phosphor` |

Commands that change a lot at once, like `:gen` and `:transpose`, show a
preview on the grid while you type them, so you can see the result before
pressing Enter.

The full key reference is in [`docs/STAGES.md`](docs/STAGES.md).

`F2` opens the instrument editor, which draws the envelope and the waveform as
you change them:

![The instrument editor: attack, decay, sustain, release, duty and volume on the left, with the envelope and a 25% pulse wave drawn on the right](docs/img/instrument-editor.png)

## Let viper write some of it

Stuck? viper has pattern generators you run from the `:` prompt. They're
deterministic: the same command and seed always give the same result.

```
:gen four                          # four-on-the-floor drums
:gen euclid noi 5 16               # 5 hits spread evenly over 16 steps
:gen chord_prog i iv V i key=Am    # a chord progression across PU1 / PU2 / TRI
:gen chord_prog doowop key=C       # presets: 12bar, doowop, canon, andalusian …
:gen bassline Am Dm E Am style=walking
:gen arp Cmaj7 updown 16 rate=2    # arpeggiator
:gen drums breakbeat fills=2
:gen cellular rule=30              # cellular automaton rhythms
```

While you type a `:gen` command, the grid shows what it would write, marked
with a dot, before you press Enter. Here `:gen arp Cmaj7 updown 16 rate=2` is
previewing on PU2:

![A :gen arp command half-typed at the bottom of the screen, with its notes shown as dotted ghost cells in the PU2 column](docs/img/gen-preview.png)

viper can also write a whole song. `viper gen` composes one from a *style*,
a small text file describing keys, tempos, chord progressions, song forms and
how busy each part should be:

```sh
viper gen --style styles/neutral --seed 1 -o songs/
```

`projects/quiet_signal.vip`, the song in the screenshot at the top, is exactly
that: seed 1 of the bundled `neutral` style, with nothing changed but the
visualizer added. Every seed gives a different song, and the same seed always
gives the same one. [`docs/GENERATION.md`](docs/GENERATION.md) covers every
generator and how to write your own style.

## Visualizers

Type `:viz` to open a visualizer pane beside the grid, and `:viz <name>` to
pick one. They draw with half-block characters in 24-bit colour, so a
terminal cell holds two pixels, and they move with the music as it plays.

![Four visualizer panes playing the same song: sprites, bars, orbit and scope](docs/img/visualizers.png)

| `:viz …`   | what it shows                                                       |
|------------|---------------------------------------------------------------------|
| `bars`     | how loud each channel is right now                                  |
| `orbit`    | one body per channel on a ring: pitch sets the angle, volume the size |
| `scope`    | the waveform, coloured by whichever channel is loudest              |
| `grid`     | the current bar as a 4×4 grid with a pulsing playhead               |
| `sprites`  | your own pixel art, animated by the music (below)                   |
| `register` | what you last yanked, ready to paste                                |

### Sprites that dance

The `sprites` view draws NES-style sprite sheets (up to three colours plus
transparent) and lets you tie any property of a sprite to the music with a
small expression language. This is the whole of the animation in
`projects/quiet_signal.vip`, saved in the song file itself:

```
@sprite load sprites/viper.png 16x16
@sprite place viper 0 8 40        # the snake: sheet, tile, x, y
@sprite place viper 3 0 18        # three notes, one per channel
@sprite place viper 3 16 18
@sprite place viper 3 32 18
@bind viper.0 scale = 2
@bind viper.0 frame = 2 - clamp(floor(noi.age * 10), 0, 2)   # tongue out on a noise hit
@bind viper.0 flipx = bar % 2                                # turn around every bar
@bind viper.1 y     = -pu1.env * 14                          # jump when PU1 plays
@bind viper.1 hue   = pu1.pitch % 360                        # colour follows pitch
```

Every line is also a command you can type with a `:` in front, so you can
build a scene live and then save it with the song. You can bind `x`, `y`,
`scale`, `rotate`, `flipx`, `flipy`, `frame`, `visible`, `hue`, `saturation`,
`value` and `palette` to sources including:

- per channel (`pu1`, `pu2`, `tri`, `noi`, `dpcm`): `.env` (loudness),
  `.pitch`, `.gate` (1 while a note is held), `.vel`, and `.age` (seconds
  since the last note)
- the song: `beat`, `bar`, `step`, `phrase`, `bpm`, `time`, `rms`

using `+ - * / %`, parentheses, and `sin`, `cos`, `abs`, `floor`, `min`,
`max` and `clamp`.

Sprite sheets can also come straight out of a NES ROM you own:
`:sprite load game.nes` reads the cartridge's graphics, `:sprite show game`
lets you browse the tiles, and `:sprite place` puts one on screen. Games that
build their graphics at run time are booted briefly so viper can read them
from video memory.

### Themes

`:set theme=phosphor` swaps the default `nes` colours for an amber CRT look
with faint scanlines:

![The tracker in the phosphor theme: amber text on dark brown with scanlines, beside the bars visualizer](docs/img/theme-phosphor.png)

## Play it live

viper is also an instrument:

- `K` turns on **live mode**: the piano keys play notes in real time without
  writing them down.
- `R` **records** what you play into the current channel while the song runs,
  snapped to the nearest step.
- `M` **mutes** the current channel.
- Save a phrase as a scene with `:scene 1 save`, then press `1`–`9` in live
  mode to **launch scenes**. They switch on the next bar, so it stays in time.
- `q` / `@` macros record performances too: scene launches, mutes and
  transposes.

## Turn it into a real NES file

```sh
viper compile mysong.vip --driver tests/fixtures/driver.bin -o mysong.nsf
```

That gives you an `.nsf` you can play in any NSF player or NES emulator.
Inside viper, `:engine apu` plays your song through an emulated NES sound chip
instead of viper's own synth, so you hear exactly what the NSF will sound
like.

An NSF needs a small 6502 program, the *sound driver*, to play the notes.
viper's driver is about 1,000 lines of 6502 assembly in
[`driver/`](driver/), with every effect viper can write in 1.7 KB. A built copy
ships in `tests/fixtures/driver.bin`, so you don't need a 6502 assembler unless
you want to change it; `make -C driver` rebuilds it byte for byte. You can also
bring your own: [`driver/ABI.md`](driver/ABI.md) is the contract.

Other things you can do with a song or NSF:

```sh
viper check song.vip                         # look for problems without opening the editor
viper render song.nsf -o mix.wav --stems stems/   # export audio, one file per channel
viper rip song.nsf -o ripped.vip             # turn an NSF back into an editable song
viper import song.mid --map map.vmap -o song.vip  # start from a MIDI file
viper dpcm encode kick.wav -o kick.dmc       # make your own drum samples
```

Run `viper --help` for every command and flag.

## Made with viper

The albums below were written or arranged in viper, compiled to NSF with the
bundled driver, and rendered through viper's emulated sound chip. Nothing was
added after the chip: no extra synths, no effects, just a volume adjustment.

| release | what it is |
|---|---|
| [What a Horrible Night to Have a Curse](https://manvsmidi.com/projects/bdm-covers/) | Fourteen Black Dahlia Murder covers. Melodic death metal on five channels, including tempo changes, 3/2 and 6/4 sections, and triplets against straight sixteenths. Also a playable NES cartridge with every track and the cover art. |
| [Operation Ivysaur / Eevee / IV](https://manvsmidi.com/projects/op-ivy-covers/) | Eighteen Operation Ivy covers in three six-track albums. Ska-punk, with the triangle doing its best to keep up with the bass player. |
| [MAGIC BYTES](https://manvsmidi.com/projects/magic-bytes/) | A four-track synthwave EP, written as a Python script that outputs `.vip` files. It ships as one 53 KB file that is a NES cartridge, a PDF and a shell script at the same time. |
| [One Song, Six Chips](https://manvsmidi.com/projects/viper-chips/) | Three original songs compiled for six different sound chips and played side by side. See [below](#beyond-the-nes). |

### How the covers are made

A cover starts as a MIDI file (usually a guitar tab export) and a short map
file that says how the band fits on the chip:

```
@song     title="..." bpm=auto
@track    midi="Lead"   ch=PU1 instr=00 flatten=top                 # lead guitar on pulse 1
@track    midi="Rhythm" ch=PU2 instr=01 flatten=root octave=-1      # rhythm guitar's root on pulse 2
@track    midi="Bass"   ch=TRI instr=02                             # bass on the triangle
@track    midi="Drums"  drums=1
@drum     36 dpcm=0                  # kick drum → a DPCM sample
@drum     42,51 noi=C-6/03           # hi-hat and ride → the noise channel
@priority dpcm=38,36  noi=49,42      # who wins when two drums land on one step
```

`viper import song.mid --map song.vmap -o song.vip` turns that into an
ordinary song file you can open, fix by hand, and compile. The importer
handles the hard parts of real music: chords squeezed onto one channel
(`flatten=top` keeps the highest note, `flatten=root` the lowest), two
guitars that share a chord, triplets and 32nd notes (`grid=48` or `grid=96`),
tempo changes, and dynamics carried into the volume column. The full map
format is in [`docs/FORMAT.md`](docs/FORMAT.md#viper-import-map-files).

## Beyond the NES

viper's songs are written for the NES's 2A03 chip, but the format and the
renderer don't stop there.

**Konami's VRC6.** Some Japanese NES cartridges carried an extra sound chip,
the VRC6, which adds two more pulse channels and a sawtooth. `viper render`
and `viper verify` emulate it, so any VRC6 NSF renders to a mix, one audio
file per channel and a register log. Writing *new* VRC6 songs needs a driver
that plays the extra channels; the bundled one is strict 2A03.

**Six chips, one song.** [viper-chips](https://github.com/sadovsky/viper-chips)
is a companion project that compiles one `.vip` file for six sound chips and
plays them side by side in the browser, with an oscilloscope on every channel
([try it](https://manvsmidi.com/play/viper-chips/)). The NES column is a real
NSF; the other five each have to rework the song to fit:

| chip | machine | what had to change |
|---|---|---|
| 2A03 | NES | Nothing. It's what viper writes for. |
| SID 6581 | Commodore 64 | Five parts on three voices: the hats borrow the harmony's voice, the kick and snare borrow the bass's. In return the lead gets a sweeping pulse width and the bass goes through the analog filter. |
| YM2612 | Sega Mega Drive | Six channels and no square waves, so every part is rebuilt as an FM instrument, and the drums become 8-bit samples. |
| DMG | Game Boy | The bass moves to the wave channel, with its waveform rewritten for every note. |
| POKEY | Atari 800 | Pitch comes from dividing a clock by an 8-bit number, so some notes land out of tune and gentle vibrato disappears. |
| Paula | Amiga | No synthesis at all: the compiler builds each instrument as a sample first, then plays it on four channels. |

Each chip reports what it had to give up, in numbers from the song that's
playing: how many hats the SID dropped, how many POKEY notes are more than
10 cents out of tune.

## Song files

Songs are plain text, so you can read them, diff them, keep them in git, or
write one by hand:

```
# viper song file
@song  bpm=140  edit_step=1  current=00

@phrase 00
  # step   PU1        PU2        TRI        NOI
  00       A-5:00:0F  A-3:01:0F  A-2:02:0F  C-4:03:0F
  01       ---        E-4:01:0F  ---        ---
  02       C-5:00:0F  A-4:01:0F  A-2:02:0F  C-3:03:0F

@instr 00  attack=2  decay=80  sustain=0.60  release=150  duty=0.50  vol=0.70
```

Each cell is `note:instrument:volume`, and `---` means nothing plays. The full
format is in [`docs/FORMAT.md`](docs/FORMAT.md).

## Going deeper

These are all optional, and covered in more detail in the docs.

**Sprites.** The `sprites` visualizer animates 4-colour sprite sheets in time
with the music. Load a PNG, or pull the graphics straight out of a NES ROM you
own:

```
:sprite load ~/roms/game.nes              # load a game's tiles
:sprite show game                         # browse them
:sprite place game 0x2A 12 8              # put tile 0x2A on screen
:bind game scale = pu1.env * 1.5 + 1      # make it pulse with PU1
:bind game y = sin(time * 4) * 6          # bob up and down
```

**Ripping.** `viper rip` reads the music back out of an NSF, out of a register
log from another emulator, or out of a game cartridge it boots itself
(`viper rip game.nes --frames 900 --press start@120 -o song.vip`). It recovers
notes, tempo, phrases, instruments and effects, and tells you which values it
read directly and which it had to guess. It's meant for study and
preservation; what you do with a transcription of someone else's music is up
to you.

**Checking against other emulators.** `viper render --log` writes every write
to the sound chip, and `viper verify` compares that log with one from another
emulator such as FCEUX. The bundled stress song matches FCEUX frame for frame.

**Arranging.** Phrases chain into an arrangement, with per-channel lengths for
polyrhythms (`:len`) and swing (`:groove`).

## Docs

- [`docs/STAGES.md`](docs/STAGES.md): every key and command
- [`docs/FORMAT.md`](docs/FORMAT.md): the `.vip` song format
- [`docs/GENERATION.md`](docs/GENERATION.md): generators and styles
- [`docs/NSF.md`](docs/NSF.md): the NSF compiler and the emulated sound chip
- [`driver/`](driver/): the 6502 sound driver and its [ABI](driver/ABI.md)
- [`docs/DESIGN.md`](docs/DESIGN.md): why viper is built the way it is

## Contributing

Issues and pull requests are welcome. Please add `cargo test` coverage for
changes to the audio engine or the `.vip` parser.

## License

MIT. See [`LICENSE`](LICENSE).
