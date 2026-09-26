//! `viper import`: Standard MIDI File → `.vip`, driven by a map file.
//!
//! The map (`.vmap`, same `@directive key=value` grammar as `.vip` and
//! `.vps`) holds every decision — which MIDI track goes to which channel,
//! how chords collapse to one voice, what each GM drum becomes — so the
//! importer stays generic and the arrangement stays a text file next to
//! the source.
//!
//! Row grid: 16th notes (four rows per quarter). Held notes become `===`
//! cells. Drums resolve one DPCM hit and one NOI hit per row by the map's
//! priority lists; a kick that loses the DPCM slot can fall back to a
//! noise thump when the noise channel is free.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};

use crate::style::kv;
use crate::{Cell, DpcmRef, Instrument, Song, CHANNELS, INSTRUMENTS, STEPS_PER_PHRASE};

// ---------------------------------------------------------------- SMF reader

#[derive(Clone, Debug)]
pub struct MidiNote {
    pub tick: u64,
    pub len: u64,
    pub key: u8,
    pub vel: u8,
}

#[derive(Clone, Debug, Default)]
pub struct MidiTrack {
    pub name: String,
    pub notes: Vec<MidiNote>,
    pub channels: Vec<u8>,
    /// Notes struck again before their note-off: the first is ended there.
    pub restruck: usize,
    /// Notes still sounding when the track ended: ended at its last tick.
    pub dangling: usize,
}

#[derive(Clone, Debug)]
pub struct Midi {
    pub ticks_per_quarter: u16,
    pub tempos: Vec<(u64, f64)>, // (tick, bpm)
    pub tracks: Vec<MidiTrack>,
}

fn vlq(b: &[u8], i: &mut usize) -> Result<u64> {
    let mut v = 0u64;
    loop {
        let c = *b.get(*i).ok_or_else(|| anyhow!("truncated MIDI (vlq)"))?;
        *i += 1;
        v = (v << 7) | (c & 0x7F) as u64;
        if c & 0x80 == 0 {
            return Ok(v);
        }
    }
}

pub fn parse_midi(bytes: &[u8]) -> Result<Midi> {
    if bytes.len() < 14 || &bytes[0..4] != b"MThd" {
        bail!("not a Standard MIDI File");
    }
    let ntrk = u16::from_be_bytes([bytes[10], bytes[11]]) as usize;
    let div = u16::from_be_bytes([bytes[12], bytes[13]]);
    if div & 0x8000 != 0 {
        bail!("SMPTE time division is not supported");
    }
    let hdr_len = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let mut pos = 8 + hdr_len;
    let mut tempos = Vec::new();
    let mut tracks = Vec::new();
    for _ in 0..ntrk {
        if pos + 8 > bytes.len() || &bytes[pos..pos + 4] != b"MTrk" {
            bail!("expected MTrk chunk at byte {}", pos);
        }
        let len = u32::from_be_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        let body = bytes.get(pos + 8..pos + 8 + len).ok_or_else(|| anyhow!("truncated MTrk"))?;
        pos += 8 + len;
        let mut i = 0usize;
        let mut tick = 0u64;
        let mut running: Option<u8> = None;
        let mut track = MidiTrack::default();
        let mut on: HashMap<(u8, u8), (u64, u8)> = HashMap::new();
        let mut stale_offs: HashMap<(u8, u8), usize> = HashMap::new();
        let byte = |i: usize| -> Result<u8> { body.get(i).copied().ok_or_else(|| anyhow!("truncated track at byte {}", i)) };
        while i < body.len() {
            tick += vlq(body, &mut i)?;
            let mut st = byte(i)?;
            if st == 0xFF {
                let typ = byte(i + 1)?;
                i += 2;
                let ln = vlq(body, &mut i)? as usize;
                let data = body.get(i..i + ln).ok_or_else(|| anyhow!("truncated track at byte {}", i))?;
                i += ln;
                match typ {
                    0x03 => track.name = String::from_utf8_lossy(data).trim().to_string(),
                    0x51 if ln == 3 => {
                        let us = ((data[0] as u32) << 16) | ((data[1] as u32) << 8) | data[2] as u32;
                        tempos.push((tick, 60_000_000.0 / us as f64));
                    }
                    _ => {}
                }
                continue;
            }
            if st == 0xF0 || st == 0xF7 {
                i += 1;
                let ln = vlq(body, &mut i)? as usize;
                i += ln;
                continue;
            }
            if st & 0x80 != 0 {
                running = Some(st);
                i += 1;
            } else {
                st = running.ok_or_else(|| anyhow!("running status without a status byte"))?;
            }
            let kind = st & 0xF0;
            let ch = st & 0x0F;
            let (a, b) = match kind {
                0xC0 | 0xD0 => {
                    let a = byte(i)?;
                    i += 1;
                    (a, 0)
                }
                _ => {
                    let (a, b) = (byte(i)?, byte(i + 1)?);
                    i += 2;
                    (a, b)
                }
            };
            if !track.channels.contains(&ch) && matches!(kind, 0x80 | 0x90) {
                track.channels.push(ch);
            }
            match kind {
                0x90 if b > 0 => {
                    if let Some((t0, v)) = on.insert((ch, a), (tick, b)) {
                        // Re-struck before its note-off: the first note ends
                        // here. Its note-off is still to come and belongs to
                        // it, so swallow that one; the next closes the second.
                        track.notes.push(MidiNote { tick: t0, len: tick.saturating_sub(t0).max(1), key: a, vel: v });
                        track.restruck += 1;
                        *stale_offs.entry((ch, a)).or_insert(0) += 1;
                    }
                }
                0x80 | 0x90 => {
                    if let Some(n) = stale_offs.get_mut(&(ch, a)).filter(|n| **n > 0) {
                        *n -= 1;
                        continue;
                    }
                    if let Some((t0, v)) = on.remove(&(ch, a)) {
                        track.notes.push(MidiNote { tick: t0, len: tick.saturating_sub(t0).max(1), key: a, vel: v });
                    }
                }
                _ => {}
            }
        }
        // A note with no note-off rings to the end of its track.
        for ((_, key), (t0, vel)) in on.drain() {
            track.notes.push(MidiNote { tick: t0, len: tick.saturating_sub(t0).max(1), key, vel });
            track.dangling += 1;
        }
        track.notes.sort_by_key(|n| (n.tick, n.key));
        tracks.push(track);
    }
    tempos.sort_by_key(|t| t.0);
    Ok(Midi { ticks_per_quarter: div, tempos, tracks })
}

// ---------------------------------------------------------------- map file

#[derive(Clone, Debug)]
pub struct TrackMap {
    pub midi: String,
    pub ch: Option<usize>,
    pub instr: u8,
    pub flatten: String,
    pub octave: i32,
    pub drums: bool,
    /// Only write where the channel is still free (a second source for a
    /// channel: a harmoniser under the rhythm part, strings in an intro).
    pub fill: bool,
    pub vibrato: Option<(u8, u8)>,
    pub vibrato_min_rows: usize,
    /// The same threshold in time, which survives a change of grid: a
    /// note shorter than this ends before its vibrato gets going and is
    /// heard as a flat sag, not a wobble.
    pub vibrato_min_ms: Option<f64>,
    /// Per-track override of the song's velocity handling.
    pub velocity: Option<Velocity>,
    /// Which of the matching MIDI tracks to take, 1-based: tabs often
    /// export two tracks with the same name.
    pub nth: usize,
}

/// What an imported note does with its MIDI velocity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Velocity {
    /// Map 1..=127 onto viper's volume column, 1..=15. The default: a MIDI
    /// file's dynamics are usually the difference between a cover that
    /// breathes and one that is flat out at every hit.
    #[default]
    Dynamic,
    /// Ignore velocity. Every note gets `vol: 0`, which viper reads as
    /// "channel default", i.e. full. Useful when a source's velocities are
    /// junk — tab exports often pin everything to one value.
    Off,
    /// Pin every note to one volume, 1..=15.
    Fixed(u8),
}

impl Velocity {
    fn parse(v: &str) -> Result<Self> {
        match v {
            "on" | "dynamic" => Ok(Self::Dynamic),
            "off" | "none" | "full" => Ok(Self::Off),
            n => {
                let n: u8 = n.parse().map_err(|_| {
                    anyhow!("velocity= wants on / off / a volume 1-15, got {:?}", v)
                })?;
                if !(1..=15).contains(&n) {
                    bail!("velocity={} is out of range (1-15, or on / off)", n);
                }
                Ok(Self::Fixed(n))
            }
        }
    }

    /// The volume column for a note played at `vel`.
    fn vol(self, vel: u8) -> u8 {
        match self {
            Self::Dynamic => {
                // Linear across the usable MIDI range. Never 0: a cell with
                // `vol: 0` means "default/full" everywhere else in viper, so
                // mapping a quiet note to 0 would play it at full blast.
                let v = vel.clamp(1, 127) as u32;
                (1 + (v - 1) * 14 / 126) as u8
            }
            Self::Off => 0,
            Self::Fixed(n) => n,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum DrumTarget {
    Dpcm(u8),
    Noi { note: u8, instr: u8 },
}

/// `@autodrums` — build a drum part for a tab that has none, out of the
/// music that is there: the kick follows another track's onsets (the
/// bass, normally), the snare marks the backbeat, the hat keeps time.
#[derive(Clone, Debug)]
pub struct AutoDrums {
    /// MIDI track whose onsets the kick follows (substring match).
    pub kick_from: String,
    /// Rows within a 16-row bar that get a snare.
    pub snare_rows: Vec<usize>,
    /// A hat every N rows; 0 = none.
    pub hat_every: usize,
    /// Crash the first row and after a rest this long; 0 = none.
    pub crash_after: usize,
    /// Minimum rows between two kicks.
    pub kick_gap: usize,
}

impl Default for AutoDrums {
    fn default() -> Self {
        Self { kick_from: String::new(), snare_rows: vec![4, 12], hat_every: 2, crash_after: 8, kick_gap: 2 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Map {
    pub title: String,
    /// Note value one row represents: 16 (default) or 32.
    pub grid: usize,
    pub artist: String,
    pub arranger: String,
    pub bpm: Option<u16>,
    pub transpose: i32,
    /// Song-wide default; a `@track` may override it.
    pub velocity: Velocity,
    pub tracks: Vec<TrackMap>,
    pub drums: BTreeMap<u8, DrumTarget>,
    pub priority_dpcm: Vec<u8>,
    pub priority_noi: Vec<u8>,
    pub fallback: BTreeMap<u8, DrumTarget>,
    pub instruments: Vec<(usize, Instrument)>,
    pub samples: Vec<DpcmRef>,
    pub driver: Option<(PathBuf, PathBuf)>,
    /// `@source midi=...` — the MIDI this map is written for, relative to
    /// the map file. Lets `viper import --map x.vmap` stand alone.
    pub source: Option<PathBuf>,
    pub autodrums: Option<AutoDrums>,
    /// `@song outro=MS`: rest appended after the last note, so the final
    /// hit's decay and release play out before the song loops or ends.
    pub outro_ms: f64,
}

fn parse_noi_target(v: &str) -> Result<DrumTarget> {
    let (n, i) = v.split_once('/').ok_or_else(|| anyhow!("noi= wants NOTE/INSTR, got {:?}", v))?;
    let note = crate::vip::decode_note_pub(n).ok_or_else(|| anyhow!("bad note {:?}", n))?;
    Ok(DrumTarget::Noi { note, instr: u8::from_str_radix(i, 16).context("noi instrument")? })
}

fn parse_fx(s: &str) -> Option<(u8, u8)> {
    let b = s.as_bytes();
    if b.len() != 3 {
        return None;
    }
    Some((b[0].to_ascii_uppercase(), u8::from_str_radix(&s[1..], 16).ok()?))
}

fn strip_comment(s: &str) -> &str {
    let mut in_token = false;
    for (i, c) in s.char_indices() {
        if c.is_whitespace() {
            in_token = false;
        } else if c == '#' && !in_token {
            return &s[..i];
        } else {
            in_token = true;
        }
    }
    s
}

pub fn parse_map(text: &str) -> Result<Map> {
    let mut m = Map { grid: 16, ..Default::default() };
    for (ln, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let Some(rest) = line.strip_prefix('@') else { bail!("line {}: expected an @directive", ln + 1) };
        let (dir, args) = match rest.find(char::is_whitespace) {
            Some(i) => (&rest[..i], rest[i..].trim()),
            None => (rest, ""),
        };
        let ctx = || format!("line {}: @{}", ln + 1, dir);
        match dir {
            "song" => {
                for (k, v) in kv(args) {
                    match k.as_str() {
                        "title" => m.title = v,
                        "artist" => m.artist = v,
                        "arranger" => m.arranger = v,
                        "bpm" => m.bpm = if v == "auto" { None } else { Some(v.parse().with_context(ctx)?) },
                        "transpose" => m.transpose = v.parse().with_context(ctx)?,
                        "velocity" => m.velocity = Velocity::parse(&v).with_context(ctx)?,
                        "outro" => m.outro_ms = v.parse().with_context(ctx)?,
                        "grid" => {
                            m.grid = v.parse().with_context(ctx)?;
                            if ![16, 32, 48, 96].contains(&m.grid) { bail!("{}: grid must be 16, 32, 48 or 96", ctx()); }
                        }
                        _ => {}
                    }
                }
            }
            "track" => {
                let mut t = TrackMap { midi: String::new(), ch: None, instr: 0, flatten: "top".into(), octave: 0, drums: false, fill: false, vibrato: None, vibrato_min_rows: 2, vibrato_min_ms: None, velocity: None, nth: 1 };
                for (k, v) in kv(args) {
                    match k.as_str() {
                        "midi" => t.midi = v,
                        "ch" => t.ch = Some(match v.to_ascii_uppercase().as_str() { "PU1" => 0, "PU2" => 1, "TRI" => 2, "NOI" => 3, "DPCM" => 4, _ => bail!("{}: unknown channel {:?}", ctx(), v) }),
                        "instr" => t.instr = u8::from_str_radix(&v, 16).with_context(ctx)?,
                        "flatten" => t.flatten = v,
                        "octave" => t.octave = v.parse().with_context(ctx)?,
                        "drums" => t.drums = v == "1" || v == "on",
                        "fill" => t.fill = v == "1" || v == "on",
                        "vibrato" => t.vibrato = Some(parse_fx(&v).filter(|f| f.0 == b'V').ok_or_else(|| anyhow!("{}: vibrato= wants Vxy (two hex digits), got {:?}", ctx(), v))?),
                        "vibrato_min_rows" => t.vibrato_min_rows = v.parse().with_context(ctx)?,
                        "vibrato_min_ms" => t.vibrato_min_ms = Some(v.parse().with_context(ctx)?),
                        "velocity" => t.velocity = Some(Velocity::parse(&v).with_context(ctx)?),
                        "nth" => t.nth = v.parse::<usize>().with_context(ctx)?.max(1),
                        _ => {}
                    }
                }
            if t.midi.is_empty() { bail!("{}: needs midi=", ctx()); }
                if !t.drums && t.ch.is_none() { bail!("{}: needs ch= or drums=1", ctx()); }
                m.tracks.push(t);
            }
            "drum" | "fallback" => {
                let (keys, rest) = match args.find(char::is_whitespace) {
                    Some(i) => (&args[..i], args[i..].trim()),
                    None => bail!("{}: want KEYS dpcm=N | noi=NOTE/INSTR", ctx()),
                };
                let mut target = None;
                for (k, v) in kv(rest) {
                    match k.as_str() {
                        "dpcm" => target = Some(DrumTarget::Dpcm(v.parse().with_context(ctx)?)),
                        "noi" => target = Some(parse_noi_target(&v).with_context(ctx)?),
                        _ => {}
                    }
                }
                let target = target.ok_or_else(|| anyhow!("{}: needs dpcm= or noi=", ctx()))?;
                for k in keys.split(',') {
                    let key: u8 = k.trim().parse().with_context(ctx)?;
                    if dir == "drum" { m.drums.insert(key, target); } else { m.fallback.insert(key, target); }
                }
            }
            "priority" => {
                for (k, v) in kv(args) {
                    let list: Vec<u8> = v.split(',').map(|t| t.trim().parse::<u8>()).collect::<Result<_, _>>().with_context(ctx)?;
                    match k.as_str() {
                        "dpcm" => m.priority_dpcm = list,
                        "noi" => m.priority_noi = list,
                        _ => {}
                    }
                }
            }
            "instr" => {
                let (idx_tok, rest) = match args.find(char::is_whitespace) {
                    Some(i) => (&args[..i], args[i..].trim()),
                    None => (args, ""),
                };
                let idx = usize::from_str_radix(idx_tok, 16).with_context(ctx)?;
                if idx >= INSTRUMENTS { bail!("{}: instrument out of range", ctx()); }
                let mut inst = Instrument::default();
                for (k, v) in kv(rest) {
                    match k.as_str() {
                        "a" => inst.attack_ms = v.parse().with_context(ctx)?,
                        "d" => inst.decay_ms = v.parse().with_context(ctx)?,
                        "s" => inst.sustain = v.parse().with_context(ctx)?,
                        "r" => inst.release_ms = v.parse().with_context(ctx)?,
                        "duty" => inst.duty = v.parse().with_context(ctx)?,
                        "vol" => inst.volume = v.parse().with_context(ctx)?,
                        _ => {}
                    }
                }
                m.instruments.push((idx, inst));
            }
            "dpcm" => {
                let (idx_tok, rest) = match args.find(char::is_whitespace) {
                    Some(i) => (&args[..i], args[i..].trim()),
                    None => bail!("{}: want NN name= path= [rate=]", ctx()),
                };
                let idx = usize::from_str_radix(idx_tok, 16).with_context(ctx)?;
                let mut r = DpcmRef { name: format!("sample{:02X}", idx), path: PathBuf::new(), rate: 15 };
                for (k, v) in kv(rest) {
                    match k.as_str() {
                        "name" => r.name = v,
                        "path" => r.path = PathBuf::from(v),
                        "rate" => r.rate = v.parse().with_context(ctx)?,
                        _ => {}
                    }
                }
                while m.samples.len() <= idx {
                    m.samples.push(DpcmRef { name: String::new(), path: PathBuf::new(), rate: 15 });
                }
                m.samples[idx] = r;
            }
            "autodrums" => {
                let mut a = AutoDrums::default();
                for (k, v) in kv(args) {
                    match k.as_str() {
                        "kick" | "kick_from" => a.kick_from = v,
                        "snare" => a.snare_rows = v.split(',').filter_map(|t| t.trim().parse().ok()).collect(),
                        "hat" => a.hat_every = v.parse().with_context(ctx)?,
                        "crash" => a.crash_after = v.parse().with_context(ctx)?,
                        "kick_gap" => a.kick_gap = v.parse().with_context(ctx)?,
                        _ => {}
                    }
                }
                m.autodrums = Some(a);
            }
            "source" => {
                for (k, v) in kv(args) {
                    if k == "midi" { m.source = Some(PathBuf::from(v)); }
                }
            }
            "driver" => {
                let (mut bin, mut sym) = (None, None);
                for (k, v) in kv(args) {
                    match k.as_str() {
                        "bin" => bin = Some(PathBuf::from(v)),
                        "sym" => sym = Some(PathBuf::from(v)),
                        _ => {}
                    }
                }
                if let Some(b) = bin {
                    let s = sym.unwrap_or_else(|| b.with_extension("sym"));
                    m.driver = Some((b, s));
                }
            }
            _ => bail!("{}: unknown directive", ctx()),
        }
    }
    if m.tracks.is_empty() {
        bail!("map has no @track lines");
    }
    Ok(m)
}

// ---------------------------------------------------------------- import

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub bpm: u16,
    pub rows: usize,
    pub phrases_total: usize,
    pub phrases_unique: usize,
    pub tracks: Vec<String>,
    pub chords_flattened: usize,
    pub voiced_chords: usize,
    pub notes_clamped: usize,
    pub tempo_changes: usize,
    pub filled_rows: usize,
    pub drums_synthesised: usize,
    pub drum_dpcm_conflicts: usize,
    pub drum_fallbacks: usize,
    pub drum_dropped: usize,
    pub noi_conflicts: usize,
    /// GM drum keys the map sends nowhere, with how many hits each.
    pub unmapped_drums: BTreeMap<u8, usize>,
    /// Notes re-struck before their note-off, and notes with no note-off.
    pub restruck: usize,
    pub dangling: usize,
    /// `V00` cells written to stop a vibrato, and notes that needed one but
    /// already carried another effect.
    pub vibrato_offs: usize,
    pub vibrato_blocked: usize,
    /// Lowest and highest volume written, so a source with no dynamics is
    /// visible rather than quietly disappointing.
    pub vol_lo: u8,
    pub vol_hi: u8,
    pub warnings: Vec<String>,
}

impl Report {
    fn note_volume(&mut self, vol: u8) {
        if self.vol_lo == 0 || vol < self.vol_lo {
            self.vol_lo = vol;
        }
        self.vol_hi = self.vol_hi.max(vol);
    }

    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} BPM, {} rows → {} phrases ({} unique); tracks: {}\nchords flattened {} (voiced across PU1/PU2 {}), notes clamped {}, tempo changes {}, fill notes placed {}, drum rows synthesised {}\ndrums: DPCM conflicts {} (fallback {}, dropped {}), noise conflicts {}",
            self.bpm, self.rows, self.phrases_total, self.phrases_unique, self.tracks.join(", "),
            self.chords_flattened, self.voiced_chords, self.notes_clamped, self.tempo_changes, self.filled_rows, self.drums_synthesised,
            self.drum_dpcm_conflicts, self.drum_fallbacks, self.drum_dropped, self.noi_conflicts
        );
        if !self.unmapped_drums.is_empty() {
            let list: Vec<String> = self.unmapped_drums.iter().map(|(k, n)| format!("{}×{}", k, n)).collect();
            s.push_str(&format!(", unmapped drums: {}", list.join(", ")));
        }
        s.push_str(&format!("\nnotes restruck {}, dangling {}; vibrato offs {}", self.restruck, self.dangling, self.vibrato_offs));
        if self.vibrato_blocked > 0 {
            s.push_str(&format!(" (blocked by another effect {})", self.vibrato_blocked));
        }
        // vol 0 means "channel default", i.e. velocity was turned off.
        s.push_str(&match (self.vol_lo, self.vol_hi) {
            (0, 0) => "\nvelocity: off (every note at channel default)".to_string(),
            (lo, hi) if lo == hi => format!(
                "\nvelocity: flat at {} — the source has no dynamics; `velocity=off` says so explicitly",
                hi,
            ),
            (lo, hi) => format!("\nvelocity: volumes {}-{}", lo, hi),
        });
        for w in &self.warnings {
            s.push_str("\nwarning: ");
            s.push_str(w);
        }
        s
    }
}

/// Per-row note events for one pitched channel after flattening.
#[derive(Clone, Copy, Debug)]
struct RowNote {
    key: u8,
    len_rows: usize,
    vel: u8,
}

/// One note competing for a row on one channel, before chord flattening.
/// Named rather than a bare tuple because velocity made it a triple and the
/// flatten rules read much better against field names.
#[derive(Clone, Copy, Debug)]
struct Cand {
    key: u8,
    len: usize,
    vel: u8,
}

/// Case-insensitive substring match on the track name (`*` matches any
/// track), taking the `nth` match (1-based) among tracks that have notes.
fn find_track<'a>(midi: &'a Midi, name: &str, nth: usize) -> Option<&'a MidiTrack> {
    let want = name.to_ascii_lowercase();
    midi.tracks
        .iter()
        .filter(|t| !t.notes.is_empty() && (want == "*" || t.name.to_ascii_lowercase().contains(&want)))
        .nth(nth.max(1) - 1)
}

pub fn import(midi: &Midi, map: &Map) -> Result<(Song, Report)> {
    let mut report = Report::default();
    // A MIDI file plays at 120 BPM until its first tempo event.
    let first_tempo = midi.tempos.iter().filter(|t| t.0 == 0).last().map(|t| t.1).unwrap_or(120.0);
    let bpm = map.bpm.unwrap_or(first_tempo.round() as u16);
    report.bpm = bpm;
    let tpq = midi.ticks_per_quarter as f64;
    // grid=16: a row is a 16th; 32: a 32nd; 48: a 48th, so 16ths and both
    // triplet sizes land on integer rows (a tab in triplets otherwise
    // rounds into a lurch of 3-row and 1-row notes); 96: a 96th, for a
    // tab that mixes 32nds with triplets. The driver quantises rows to
    // frames either way, so a finer grid costs nothing in timing.
    let rows_per_quarter = match map.grid { 32 => 8, 48 => 12, 96 => 24, _ => 4 } as usize;
    let row_ticks = tpq / rows_per_quarter as f64;
    if row_ticks < 1.0 {
        report.warnings.push(format!("grid={} is finer than the MIDI's {} ticks per quarter; onsets will collide", map.grid, tpq));
    }
    let to_row = |tick: u64| -> usize { (tick as f64 / row_ticks).round() as usize };
    // `@autodrums` is written in 16ths; scale its rows to the grid.
    let per16 = rows_per_quarter / 4;

    // A row is a 16th (or 32nd with grid=32), so at grid=32 the row clock
    // runs twice as fast: the driver's speed is set from bpm * 2 there, and
    // mid-song tempo changes ride along in the same units.
    let grid_mul = rows_per_quarter as f64 / 4.0;

    // --- pitched tracks: notes per row, chord sets kept for the cross-track rule
    let mut chords: Vec<BTreeMap<usize, Vec<Cand>>> = Vec::new(); // per track: row -> candidates
    let mut pitched: Vec<(usize, &TrackMap)> = Vec::new();
    let mut drum_tracks: Vec<(&MidiTrack, &TrackMap)> = Vec::new();
    for tm in &map.tracks {
        let Some(t) = find_track(midi, &tm.midi, tm.nth) else {
            bail!("no MIDI track matching {:?} (nth={}) (have: {})", tm.midi, tm.nth, midi.tracks.iter().map(|t| format!("{:?}", t.name)).collect::<Vec<_>>().join(", "));
        };
        report.tracks.push(format!("{} → {}", t.name, if tm.drums { "drums".to_string() } else { ["PU1", "PU2", "TRI", "NOI", "DPCM"][tm.ch.unwrap()].to_string() }));
        report.restruck += t.restruck;
        report.dangling += t.dangling;
        if tm.drums {
            drum_tracks.push((t, tm));
            continue;
        }
        let mut rows: BTreeMap<usize, Vec<Cand>> = BTreeMap::new();
        for n in &t.notes {
            let r = to_row(n.tick);
            let len = ((n.len as f64 / row_ticks).round() as usize).max(1);
            rows.entry(r).or_default().push(Cand { key: n.key, len, vel: n.vel });
        }
        chords.push(rows);
        pitched.push((chords.len() - 1, tm));
    }

    // cross-track rule: PU1 and PU2 share a chord → PU2 root, PU1 fifth
    let pu1 = pitched.iter().find(|(_, tm)| tm.ch == Some(0)).map(|(i, _)| *i);
    let pu2 = pitched.iter().find(|(_, tm)| tm.ch == Some(1)).map(|(i, _)| *i);
    let mut voiced: HashMap<(usize, usize), u8> = HashMap::new(); // (track idx, row) -> key
    if let (Some(a), Some(b)) = (pu1, pu2) {
        let rows_a: Vec<usize> = chords[a].keys().copied().collect();
        for r in rows_a {
            let (Some(ca), Some(cb)) = (chords[a].get(&r), chords[b].get(&r)) else { continue };
            if ca.len() < 2 || cb.len() < 2 { continue; }
            let pcs = |c: &Vec<Cand>| -> Vec<u8> { let mut v: Vec<u8> = c.iter().map(|c| c.key % 12).collect(); v.sort(); v.dedup(); v };
            if pcs(ca) != pcs(cb) { continue; }
            let root = cb.iter().map(|c| c.key).min().unwrap();
            let fifth = ca.iter().map(|c| c.key).filter(|k| (k + 12 - root % 12) % 12 == 7).min();
            if let Some(f) = fifth {
                voiced.insert((a, r), f);
                voiced.insert((b, r), root);
                report.voiced_chords += 1;
            }
        }
    }

    // flatten to one note per row per channel
    let mut lanes: Vec<(usize, BTreeMap<usize, RowNote>, &TrackMap)> = Vec::new();
    for &(ti, tm) in &pitched {
        let mut lane: BTreeMap<usize, RowNote> = BTreeMap::new();
        for (r, cands) in &chords[ti] {
            let picked = if let Some(&k) = voiced.get(&(ti, *r)) {
                // The voicing rule chose a pitch; take that candidate whole so
                // its own velocity travels with it.
                cands.iter().find(|c| c.key == k).copied()
                    .unwrap_or(Cand { key: k, len: 1, vel: 100 })
            } else {
                if cands.len() > 1 { report.chords_flattened += 1; }
                *match tm.flatten.as_str() {
                    "root" => cands.iter().min_by_key(|c| c.key),
                    _ => cands.iter().max_by_key(|c| c.key),
                }.unwrap()
            };
            let (key, len) = (picked.key, picked.len);
            let mut k = key as i32 + tm.octave * 12 + map.transpose;
            let floor = match tm.ch { Some(2) => 24, _ => 33 }; // TRI down to C1, pulses down to A-1
            if k < floor { k += 12 * ((floor - k + 11) / 12); report.notes_clamped += 1; }
            // compile clamps the triangle at B-7 (107); drop an octave rather
            // than let everything above play as that one pitch.
            let ceil = match tm.ch { Some(2) => 107, _ => 119 };
            if k > ceil { k -= 12 * ((k - ceil + 11) / 12); report.notes_clamped += 1; }
            lane.insert(*r, RowNote { key: k as u8, len_rows: len, vel: picked.vel });
        }
        lanes.push((tm.ch.unwrap(), lane, tm));
    }

    // --- drums
    // (gm key, velocity) per row: a ghost note and an accent are the same
    // drum, and dropping the difference is what made imported kits sound flat.
    // Several drums=1 tracks merge into one kit, each keeping its own
    // velocity handling.
    let mut drum_rows: BTreeMap<usize, Vec<(u8, u8, Velocity)>> = BTreeMap::new();
    for (t, tm) in &drum_tracks {
        let vh = tm.velocity.unwrap_or(map.velocity);
        for n in &t.notes {
            drum_rows.entry(to_row(n.tick)).or_default().push((n.key, n.vel, vh));
        }
    }

    // --- tempo map: every change after the start, at the row it lands on.
    // Values are row-BPM (bpm × grid_mul), the units of `@song bpm`. With a
    // fixed `bpm=` in the map the MIDI's changes still apply, scaled so the
    // song starts at the map's tempo.
    let song_bpm = ((bpm as f64 * grid_mul).round() as u16).max(1);
    let scale = map.bpm.map(|b| b as f64 / first_tempo).unwrap_or(1.0);
    let mut raw: Vec<(usize, u16)> = Vec::new();
    for (tick, t) in midi.tempos.iter().filter(|t| t.0 > 0) {
        let row = to_row(*tick);
        let val = (t * scale * grid_mul).round() as u16;
        if val == 0 { continue; }
        // Several changes on one row: the last is the one in effect.
        match raw.last_mut() {
            Some(l) if l.0 == row => l.1 = val,
            _ => raw.push((row, val)),
        }
    }
    let mut tempo_map: Vec<(usize, u16)> = Vec::new();
    let mut in_effect = song_bpm;
    for (row, val) in raw {
        if val != in_effect {
            tempo_map.push((row, val));
            in_effect = val;
        }
    }
    if map.bpm.is_some() && !tempo_map.is_empty() && (scale - 1.0).abs() > 1e-9 {
        report.warnings.push(format!("bpm={} is fixed; the MIDI's {} tempo change(s) are scaled by {:.3} to match", bpm, tempo_map.len(), scale));
    }
    report.tempo_changes = tempo_map.len();

    // --- a drum part for a tab that has none
    if drum_rows.is_empty() {
        if let Some(a) = &map.autodrums {
            // A synthesised kit has no dynamics of its own; every hit lands
            // at the same solid velocity and the map's `velocity=` handling
            // decides what that becomes on the tracker side.
            const AUTO_VEL: u8 = 100;
            let src = pitched.iter().find(|(_, tm)| tm.midi.to_ascii_lowercase().contains(&a.kick_from.to_ascii_lowercase()));
            let onsets: Vec<usize> = match src {
                Some((ti, _)) => chords[*ti].keys().copied().collect(),
                None => {
                    report.warnings.push(format!("@autodrums kick={:?} matches no mapped track; kick follows the first one", a.kick_from));
                    chords.first().map(|c| c.keys().copied().collect()).unwrap_or_default()
                }
            };
            let last_row = onsets.iter().copied().max().unwrap_or(0);
            let mut last_kick = usize::MAX;
            for r in &onsets {
                if last_kick == usize::MAX || r.saturating_sub(last_kick) >= (a.kick_gap * per16).max(1) {
                    drum_rows.entry(*r).or_default().push((36, AUTO_VEL, map.velocity));
                    last_kick = *r;
                }
            }
            for r in 0..=last_row {
                let in_bar = r % (16 * per16);
                if in_bar % per16 == 0 && a.snare_rows.contains(&(in_bar / per16)) {
                    drum_rows.entry(r).or_default().push((38, AUTO_VEL, map.velocity));
                }
                if a.hat_every > 0 && r % (a.hat_every * per16) == 0 {
                    drum_rows.entry(r).or_default().push((42, AUTO_VEL, map.velocity));
                }
            }
            if a.crash_after > 0 {
                let mut prev = usize::MAX;
                for r in &onsets {
                    if prev == usize::MAX || r - prev >= a.crash_after * per16 {
                        drum_rows.entry(*r).or_default().push((49, AUTO_VEL, map.velocity));
                    }
                    prev = *r;
                }
            }
            report.drums_synthesised = drum_rows.len();
        }
    }

    // --- total rows
    let mut last_row = 0usize;
    for (_, lane, _) in &lanes {
        for (r, n) in lane { last_row = last_row.max(r + n.len_rows); }
    }
    if let Some((&r, _)) = drum_rows.iter().next_back() { last_row = last_row.max(r + 1); }
    // Frames per row at a row, following the tempo map (900 / row-BPM, as
    // the driver counts), for thresholds given in time.
    let bpm_at = |row: usize| tempo_map.iter().take_while(|t| t.0 <= row).last().map(|t| t.1).unwrap_or(song_bpm);
    let frames_per_row = |row: usize| 900.0 / bpm_at(row).max(1) as f64;
    const FRAME_MS: f64 = 1000.0 / 60.0988;
    if map.outro_ms > 0.0 {
        let mut ms = 0.0;
        while ms < map.outro_ms {
            ms += frames_per_row(last_row) * FRAME_MS;
            last_row += 1;
        }
    }
    let total_rows = last_row.div_ceil(STEPS_PER_PHRASE) * STEPS_PER_PHRASE;
    report.rows = total_rows;
    let nphr = total_rows / STEPS_PER_PHRASE;

    // --- grid
    let mut grid: Vec<[Cell; CHANNELS]> = vec![[Cell::default(); CHANNELS]; total_rows];
    for (ch, lane, tm) in &lanes {
        for (r, n) in lane {
            // A fill track only writes where its channel is free. Its onset
            // may land on the last hold row of the note before it (tab
            // exports round note-offs onto the next onset's row); cutting
            // that row keeps the fill continuous instead of dropping the
            // note and leaving a gap. A hold that continues past the onset
            // is a real sustain and still wins. Later rows stop at the next
            // onset below.
            if tm.fill {
                let cell = grid[*r][*ch];
                let sustained = cell.hold && r + 1 < total_rows && grid[r + 1][*ch].hold;
                if cell.note.is_some() || sustained { continue; }
                report.filled_rows += 1;
            }
            // The predicate ignores the vibrato itself: a note shorter than the
            // threshold gets no vibrato whatever depth was configured.
            let long_enough = n.len_rows >= tm.vibrato_min_rows
                && tm.vibrato_min_ms.is_none_or(|min| (*r..r + n.len_rows).map(frames_per_row).sum::<f64>() * FRAME_MS >= min);
            let fx = tm.vibrato.filter(|_| long_enough);
            let vol = tm.velocity.unwrap_or(map.velocity).vol(n.vel);
            report.note_volume(vol);
            grid[*r][*ch] = Cell { note: Some(n.key), instr: tm.instr, vol, fx, hold: false };
            for h in 1..n.len_rows {
                let rr = r + h;
                if rr >= total_rows { break; }
                if grid[rr][*ch].note.is_some() { break; } // a new onset wins
                grid[rr][*ch] = Cell::hold();
            }
            // This onset cut short whatever was sounding: hold rows past its
            // own end belong to an earlier, longer note and must not extend
            // this one. (A lane is walked in row order, so nothing later has
            // been written yet.) Fill notes only write where the channel is
            // free, so they never cut anything.
            if !tm.fill {
                let mut rr = r + n.len_rows;
                while rr < total_rows && grid[rr][*ch].hold && grid[rr][*ch].note.is_none() {
                    grid[rr][*ch] = Cell::default();
                    rr += 1;
                }
            }
        }
    }
    for (r, keys) in &drum_rows {
        let mut dpcm_hits: Vec<(u8, u8, (u8, Velocity))> = Vec::new(); // (gm key, slot, vel)
        let mut noi_hits: Vec<(u8, u8, u8, (u8, Velocity))> = Vec::new(); // (gm key, note, instr, vel)
        let mut seen = Vec::new();
        for &(k, vel, vh) in keys {
            if seen.contains(&k) { continue; }
            seen.push(k);
            match map.drums.get(&k) {
                Some(DrumTarget::Dpcm(slot)) => dpcm_hits.push((k, *slot, (vel, vh))),
                Some(DrumTarget::Noi { note, instr }) => noi_hits.push((k, *note, *instr, (vel, vh))),
                None => *report.unmapped_drums.entry(k).or_default() += 1,
            }
        }
        let rank = |list: &Vec<u8>, k: u8| list.iter().position(|&x| x == k).unwrap_or(usize::MAX);
        if dpcm_hits.len() > 1 { report.drum_dpcm_conflicts += 1; }
        dpcm_hits.sort_by_key(|(k, _, _)| rank(&map.priority_dpcm, *k));
        if noi_hits.len() > 1 { report.noi_conflicts += 1; }
        // Losers on the DPCM slot with a fallback join the noise channel's
        // contest. Listed in the noise priority they compete by rank (a kick
        // can outrank a hat); unlisted they rank last, so they only take the
        // channel when it is otherwise free.
        let direct = noi_hits.len();
        for (k, _, vel) in dpcm_hits.iter().skip(1) {
            match map.fallback.get(k) {
                Some(DrumTarget::Noi { note, instr }) => noi_hits.push((*k, *note, *instr, *vel)),
                _ => report.drum_dropped += 1,
            }
        }
        let fallbacks = noi_hits.len() - direct;
        // Stable: a direct hit beats a fallback of the same rank.
        let mut ranked: Vec<(usize, (u8, u8, u8, (u8, Velocity)))> = noi_hits.into_iter().enumerate().collect();
        ranked.sort_by_key(|(i, (k, _, _, _))| (rank(&map.priority_noi, *k), *i >= direct));
        let won_by_fallback = ranked.first().is_some_and(|(i, _)| *i >= direct);
        report.drum_fallbacks += won_by_fallback as usize;
        report.drum_dropped += fallbacks - won_by_fallback as usize;
        let noi_hits: Vec<(u8, u8, u8, (u8, Velocity))> = ranked.into_iter().map(|(_, h)| h).collect();
        if let Some((_, slot, (vel, vh))) = dpcm_hits.first() {
            let vol = vh.vol(*vel);
            report.note_volume(vol);
            grid[*r][4] = Cell { note: Some(60 + slot), instr: 0, vol, fx: None, hold: false };
        }
        if let Some((_, note, instr, (vel, vh))) = noi_hits.first() {
            let vol = vh.vol(*vel);
            report.note_volume(vol);
            grid[*r][3] = Cell { note: Some(*note), instr: *instr, vol, fx: None, hold: false };
        }
    }

    // --- vibrato off. The driver's vibrato is a channel state that lasts
    // until something changes it, not a property of one note: turn it off on
    // the first note that should not wobble. Start as "unknown" so the first
    // note, which is also where the loop lands, says so explicitly. This
    // runs on absolute rows, before phrases are shared, so every place a
    // phrase is used gets the V00 it needs. A channel with no vibrato at all
    // is left alone.
    for ch in 0..3 {
        if !grid.iter().any(|row| matches!(row[ch].fx, Some((b'V', p)) if p != 0)) { continue; }
        let mut vib_on = true;
        for row in grid.iter_mut() {
            let c = &mut row[ch];
            if c.note.is_none() { continue; }
            match c.fx {
                Some((b'V', p)) if p != 0 => vib_on = true,
                Some((b'V', _)) => vib_on = false,
                None if vib_on => {
                    c.fx = Some((b'V', 0));
                    vib_on = false;
                    report.vibrato_offs += 1;
                }
                Some(_) if vib_on => report.vibrato_blocked += 1,
                _ => {}
            }
        }
    }

    // --- phrases + order (dedupe identical phrases)
    let mut song = Song { bpm: song_bpm, ..Default::default() };
    song.tempo_map = tempo_map;
    let (phrases, order) = crate::phrases_from_rows(&grid)?;
    song.phrases = phrases;
    song.order = order;
    report.phrases_total = nphr;
    report.phrases_unique = song.phrases.len();
    song.loop_pos = 0;
    song.current_phrase = song.order.first().copied().unwrap_or(0);
    for (i, inst) in &map.instruments {
        song.instruments[*i] = *inst;
    }
    song.title = map.title.clone();
    song.artist = if map.arranger.is_empty() { map.artist.clone() } else { format!("{} (arr. {})", map.artist, map.arranger) };
    song.samples = map.samples.clone();
    song.driver = map.driver.clone();
    Ok((song, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a tiny format-1 SMF from (tick, len, key) notes, all at
    /// velocity 100. Most tests do not care about dynamics.
    fn smf(bpm: u32, tracks: &[(&str, u8, &[(u64, u64, u8)])]) -> Vec<u8> {
        let with_vel: Vec<(&str, u8, Vec<(u64, u64, u8, u8)>)> = tracks
            .iter()
            .map(|(n, c, ns)| (*n, *c, ns.iter().map(|(t, l, k)| (*t, *l, *k, 100u8)).collect()))
            .collect();
        let borrowed: Vec<(&str, u8, &[(u64, u64, u8, u8)])> =
            with_vel.iter().map(|(n, c, ns)| (*n, *c, ns.as_slice())).collect();
        smf_vel(bpm, &borrowed)
    }

    /// The same, with an explicit velocity per note.
    fn smf_vel(bpm: u32, tracks: &[(&str, u8, &[(u64, u64, u8, u8)])]) -> Vec<u8> {
        fn vlq(v: u64) -> Vec<u8> {
            let mut b = vec![(v & 0x7F) as u8];
            let mut v = v >> 7;
            while v > 0 { b.push((v & 0x7F) as u8 | 0x80); v >>= 7; }
            b.reverse();
            b
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"MThd");
        out.extend_from_slice(&6u32.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&((tracks.len() + 1) as u16).to_be_bytes());
        out.extend_from_slice(&480u16.to_be_bytes());
        let us = 60_000_000 / bpm;
        let mut t0 = vec![0x00, 0xFF, 0x51, 0x03, (us >> 16) as u8, (us >> 8) as u8, us as u8, 0x00, 0xFF, 0x2F, 0x00];
        let mut chunk = b"MTrk".to_vec();
        chunk.extend_from_slice(&(t0.len() as u32).to_be_bytes());
        chunk.append(&mut t0);
        out.extend_from_slice(&chunk);
        for (name, ch, notes) in tracks {
            let mut ev: Vec<(u64, Vec<u8>)> = Vec::new();
            for (t, l, k, vel) in notes.iter() {
                ev.push((*t, vec![0x90 | ch, *k, *vel]));
                ev.push((*t + *l, vec![0x80 | ch, *k, 0]));
            }
            ev.sort_by_key(|e| e.0);
            let mut body = vec![0x00, 0xFF, 0x03];
            body.extend_from_slice(&vlq(name.len() as u64));
            body.extend_from_slice(name.as_bytes());
            let mut last = 0;
            for (t, bytes) in ev {
                body.extend_from_slice(&vlq(t - last));
                last = t;
                body.extend_from_slice(&bytes);
            }
            body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
            out.extend_from_slice(b"MTrk");
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(&body);
        }
        out
    }

    const MAP: &str = "@song title=\"T\" artist=\"A\" bpm=auto\n@track midi=lead ch=PU1 instr=00 flatten=top vibrato=V42 vibrato_min_rows=2\n@track midi=rhythm ch=PU2 instr=01 flatten=root octave=-1\n@track midi=bass ch=TRI instr=02\n@track midi=drums drums=1\n@drum 36 dpcm=0\n@drum 38 dpcm=1\n@drum 42 noi=C-6/03\n@drum 49 noi=C-5/04\n@priority dpcm=38,36 noi=49,42\n@fallback 36 noi=C-2/05\n@instr 00 a=0 d=20 s=0.8 r=40 duty=0.25 vol=0.8\n";

    #[test]
    fn parses_running_status_tempo_and_names() {
        let bytes = smf(217, &[("Lead Guitar", 0, &[(0, 480, 64), (480, 240, 66)])]);
        let m = parse_midi(&bytes).unwrap();
        assert_eq!(m.ticks_per_quarter, 480);
        assert!((m.tempos[0].1 - 217.0).abs() < 0.1);
        assert_eq!(m.tracks[1].name, "Lead Guitar");
        assert_eq!(m.tracks[1].notes.len(), 2);
        assert_eq!(m.tracks[1].notes[0].len, 480);
    }

    #[test]
    fn import_holds_flattens_voices_and_resolves_drums() {
        // lead: E4 for 2 rows then a power chord (E4 B4 E5) on row 4; rhythm: same chord on row 4, plus E2 root; bass; drums with kick+snare together
        let bytes = smf(200, &[
            ("Lead", 0, &[(0, 240, 64), (480, 120, 64), (480, 120, 71), (480, 120, 76)]),
            ("Rhythm", 1, &[(0, 120, 40), (480, 120, 64), (480, 120, 71), (480, 120, 76)]),
            ("Bass", 2, &[(0, 480, 28)]),
            ("Drums", 9, &[(0, 60, 36), (0, 60, 38), (0, 60, 42), (120, 60, 36), (120, 60, 49)]),
        ]);
        let midi = parse_midi(&bytes).unwrap();
        let map = parse_map(MAP).unwrap();
        let (song, rep) = import(&midi, &map).unwrap();
        assert_eq!(rep.bpm, 200);
        let p = &song.phrases[song.order[0]];
        // lead E4 on row 0 with vibrato (2 rows) and a hold on row 1, release on row 2
        assert_eq!(p.cells[0][0].note, Some(64));
        assert_eq!(p.cells[0][0].fx, Some((b'V', 0x42)));
        assert!(p.cells[1][0].hold);
        assert!(!p.cells[2][0].hold && p.cells[2][0].note.is_none());
        // row 4: same chord on both → PU2 root (E4 -12 = E3), PU1 fifth (B4)
        assert_eq!(p.cells[4][0].note, Some(71));
        assert_eq!(p.cells[4][1].note, Some(52));
        assert_eq!(rep.voiced_chords, 1);
        // bass 4 rows: note + 3 holds
        assert_eq!(p.cells[0][2].note, Some(28));
        assert!(p.cells[1][2].hold && p.cells[3][2].hold);
        // drums row 0: snare wins DPCM (slot 1 → C#4), kick can't fall back (hat on NOI) → dropped; hat on NOI
        assert_eq!(p.cells[0][4].note, Some(61));
        assert_eq!(p.cells[0][3].note, Some(84));
        // row 1: kick alone... no: row 1 has kick + crash → kick on DPCM, crash on NOI
        assert_eq!(p.cells[1][4].note, Some(60));
        assert_eq!(p.cells[1][3].note, Some(72));
        assert_eq!(rep.drum_dpcm_conflicts, 1);
        assert_eq!(rep.drum_dropped, 1);
        assert_eq!(song.title, "T");
        // round trip through .vip keeps holds
        let text = crate::vip::to_vip(&song);
        let (back, _) = crate::vip::from_vip(&text).unwrap();
        assert!(back.phrases[back.order[0]].cells[1][0].hold);
    }

    #[test]
    fn fallback_kick_lands_on_free_noise_channel() {
        let bytes = smf(200, &[("Drums", 9, &[(0, 60, 36), (0, 60, 38)])]);
        let midi = parse_midi(&bytes).unwrap();
        let map = parse_map("@track midi=drums drums=1\n@drum 36 dpcm=0\n@drum 38 dpcm=1\n@priority dpcm=38,36\n@fallback 36 noi=C-2/05\n").unwrap();
        let (song, rep) = import(&midi, &map).unwrap();
        let p = &song.phrases[0];
        assert_eq!(p.cells[0][4].note, Some(61));
        assert_eq!(p.cells[0][3].note, Some(36));
        assert_eq!(p.cells[0][3].instr, 5);
        assert_eq!(rep.drum_fallbacks, 1);
    }
    #[test]
    fn velocity_maps_onto_the_volume_column() {
        // The mapping never yields 0: viper reads `vol: 0` as "channel
        // default", i.e. full, so a quiet note mapped to 0 would blare.
        assert_eq!(Velocity::Dynamic.vol(1), 1);
        assert_eq!(Velocity::Dynamic.vol(127), 15);
        assert_eq!(Velocity::Dynamic.vol(64), 8);
        assert_eq!(Velocity::Dynamic.vol(0), 1, "a zero-velocity note still sounds");
        // Monotonic across the whole range.
        let mut prev = 0;
        for v in 1..=127u8 {
            let got = Velocity::Dynamic.vol(v);
            assert!(got >= prev && (1..=15).contains(&got), "vel {} -> {}", v, got);
            prev = got;
        }
        assert_eq!(Velocity::Off.vol(90), 0);
        assert_eq!(Velocity::Fixed(6).vol(127), 6);
    }

    #[test]
    fn velocity_parses_its_three_forms_and_rejects_the_rest() {
        assert_eq!(Velocity::parse("on").unwrap(), Velocity::Dynamic);
        assert_eq!(Velocity::parse("off").unwrap(), Velocity::Off);
        assert_eq!(Velocity::parse("9").unwrap(), Velocity::Fixed(9));
        for bad in ["0", "16", "loud", ""] {
            assert!(Velocity::parse(bad).is_err(), "{:?} should be rejected", bad);
        }
    }

    #[test]
    fn an_imported_note_carries_its_own_velocity() {
        // Three notes, quiet to loud, on the lead; the drum track gets an
        // accent and a ghost note on the same drum.
        let bytes = smf_vel(200, &[
            ("Lead", 0, &[(0, 120, 64, 20), (120, 120, 65, 80), (240, 120, 66, 127)]),
            ("Drums", 9, &[(0, 60, 36, 127), (120, 60, 36, 30)]),
        ]);
        let midi = parse_midi(&bytes).unwrap();
        let map = parse_map(
            "@song title=\"T\" bpm=auto\n@track midi=Lead ch=PU1 instr=00\n@track midi=Drums drums=1\n@drum 36 dpcm=0\n",
        ).unwrap();
        let (song, report) = import(&midi, &map).unwrap();
        let p = &song.phrases[0];
        assert_eq!(p.cells[0][0].vol, Velocity::Dynamic.vol(20));
        assert_eq!(p.cells[1][0].vol, Velocity::Dynamic.vol(80));
        assert_eq!(p.cells[2][0].vol, Velocity::Dynamic.vol(127));
        assert!(p.cells[0][0].vol < p.cells[2][0].vol, "quiet note is quieter");
        // Drums too: an accent and a ghost note are the same drum.
        assert_eq!(p.cells[0][4].vol, Velocity::Dynamic.vol(127));
        assert_eq!(p.cells[1][4].vol, Velocity::Dynamic.vol(30));
        assert!(report.summary().contains("velocity: volumes"), "{}", report.summary());
    }

    #[test]
    fn velocity_can_be_turned_off_globally_or_pinned_per_track() {
        let bytes = smf_vel(200, &[
            ("Lead", 0, &[(0, 120, 64, 20)]),
            ("Bass", 2, &[(0, 120, 40, 20)]),
        ]);
        let midi = parse_midi(&bytes).unwrap();

        // Off: every note back to the channel default, which is what the
        // importer did before it read velocity at all.
        let off = parse_map(
            "@song bpm=auto velocity=off\n@track midi=Lead ch=PU1 instr=00\n@track midi=Bass ch=TRI instr=02\n",
        ).unwrap();
        let (song, report) = import(&midi, &off).unwrap();
        assert_eq!(song.phrases[0].cells[0][0].vol, 0);
        assert!(report.summary().contains("velocity: off"), "{}", report.summary());

        // A per-track override beats the song default in both directions.
        let mixed = parse_map(
            "@song bpm=auto velocity=off\n@track midi=Lead ch=PU1 instr=00 velocity=on\n@track midi=Bass ch=TRI instr=02 velocity=12\n",
        ).unwrap();
        let (song, _) = import(&midi, &mixed).unwrap();
        assert_eq!(song.phrases[0].cells[0][0].vol, Velocity::Dynamic.vol(20));
        assert_eq!(song.phrases[0].cells[0][2].vol, 12);
    }

    #[test]
    fn a_source_with_no_dynamics_says_so() {
        // Tab exports routinely pin every note to one velocity. Mapping that
        // is harmless but pointless, and the report should name it rather
        // than leave you wondering why nothing varies.
        let bytes = smf_vel(200, &[("Lead", 0, &[(0, 120, 64, 100), (120, 120, 65, 100)])]);
        let midi = parse_midi(&bytes).unwrap();
        let map = parse_map("@song bpm=auto\n@track midi=Lead ch=PU1 instr=00\n").unwrap();
        let (_, report) = import(&midi, &map).unwrap();
        assert!(report.summary().contains("velocity: flat at"), "{}", report.summary());
        assert!(report.summary().contains("velocity=off"), "and suggests the fix");
    }

    /// A format-1 SMF from raw events, for what `smf` cannot say: several
    /// tempo events, overlapping notes, missing note-offs. Track 0 holds the
    /// tempos as (tick, bpm); each other track is (name, [(tick, bytes)]).
    fn smf_raw(tempos: &[(u64, u32)], tracks: &[(&str, Vec<(u64, Vec<u8>)>)]) -> Vec<u8> {
        fn vlq(v: u64) -> Vec<u8> {
            let mut b = vec![(v & 0x7F) as u8];
            let mut v = v >> 7;
            while v > 0 { b.push((v & 0x7F) as u8 | 0x80); v >>= 7; }
            b.reverse();
            b
        }
        fn chunk(out: &mut Vec<u8>, mut ev: Vec<(u64, Vec<u8>)>) {
            ev.sort_by_key(|e| e.0);
            let mut body = Vec::new();
            let mut last = 0;
            for (t, bytes) in ev {
                body.extend_from_slice(&vlq(t - last));
                last = t;
                body.extend_from_slice(&bytes);
            }
            body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
            out.extend_from_slice(b"MTrk");
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(&body);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"MThd");
        out.extend_from_slice(&6u32.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&((tracks.len() + 1) as u16).to_be_bytes());
        out.extend_from_slice(&480u16.to_be_bytes());
        let t0: Vec<(u64, Vec<u8>)> = tempos.iter().map(|&(t, bpm)| {
            let us = 60_000_000 / bpm;
            (t, vec![0xFF, 0x51, 0x03, (us >> 16) as u8, (us >> 8) as u8, us as u8])
        }).collect();
        chunk(&mut out, t0);
        for (name, ev) in tracks {
            let mut ev = ev.clone();
            let mut named = vec![0xFF, 0x03];
            named.extend_from_slice(&vlq(name.len() as u64));
            named.extend_from_slice(name.as_bytes());
            ev.insert(0, (0, named));
            chunk(&mut out, ev);
        }
        out
    }

    fn on(t: u64, k: u8) -> (u64, Vec<u8>) { (t, vec![0x90, k, 100]) }
    fn off(t: u64, k: u8) -> (u64, Vec<u8>) { (t, vec![0x80, k, 0]) }

    const LEAD: &str = "@song title=T bpm=auto\n@track midi=lead ch=PU1 vibrato=V42 vibrato_min_rows=2\n@track midi=fills ch=PU1 fill=1\n";

    #[test]
    fn a_restruck_note_ends_the_first_and_a_missing_note_off_rings_to_the_end() {
        // E4 struck at 0 and 240, note-offs at 480 and 720; G4 never released.
        let bytes = smf_raw(&[(0, 120)], &[("lead", vec![on(0, 64), on(240, 64), off(480, 64), off(720, 64), on(720, 67), (960, vec![0xB0, 7, 100])])]);
        let m = parse_midi(&bytes).unwrap();
        let t = &m.tracks[1];
        let e4: Vec<(u64, u64)> = t.notes.iter().filter(|n| n.key == 64).map(|n| (n.tick, n.len)).collect();
        assert_eq!(e4, vec![(0, 240), (240, 480)]);
        assert_eq!(t.restruck, 1);
        assert_eq!(t.dangling, 1);
        assert_eq!(t.notes.iter().find(|n| n.key == 67).map(|n| n.len), Some(240));
    }

    #[test]
    fn a_truncated_track_is_an_error_not_a_panic() {
        let mut bytes = smf_raw(&[(0, 120)], &[("lead", vec![on(0, 64), off(480, 64)])]);
        // Cut the last track mid-event and fix up its chunk length.
        let n = bytes.len();
        bytes.truncate(n - 6);
        let at = bytes.windows(4).rposition(|w| w == b"MTrk").unwrap();
        let len = (bytes.len() - at - 8) as u32;
        bytes[at + 4..at + 8].copy_from_slice(&len.to_be_bytes());
        assert!(parse_midi(&bytes).is_err());
    }

    #[test]
    fn vibrato_is_turned_off_on_the_first_note_that_should_not_wobble() {
        // 4 rows (V42), 1 row (V00), 1 row (nothing), 4 rows (V42), 2 rows (V42 again).
        let bytes = smf_raw(&[(0, 120)], &[("lead", vec![
            on(0, 64), off(480, 64), on(480, 65), off(600, 65), on(600, 66), off(720, 66),
            on(720, 67), off(1200, 67), on(1200, 69), off(1440, 69),
        ])]);
        let map = parse_map("@song title=T bpm=auto\n@track midi=lead ch=PU1 vibrato=V42 vibrato_min_rows=2\n").unwrap();
        let (song, rep) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        let p = &song.phrases[song.order[0]];
        let fx = |r: usize| p.cells[r][0].fx;
        assert_eq!(fx(0), Some((b'V', 0x42)));
        assert_eq!(fx(4), Some((b'V', 0)));
        assert_eq!(fx(5), None);
        assert_eq!(fx(6), Some((b'V', 0x42)));
        assert_eq!(fx(10), Some((b'V', 0x42)));
        assert_eq!(rep.vibrato_offs, 1);
        // A channel with no vibrato anywhere gets no V00 at all.
        assert!(p.cells.iter().all(|row| row[1].fx.is_none()));
    }

    #[test]
    fn a_fill_note_after_a_vibrato_note_is_steady() {
        let bytes = smf_raw(&[(0, 120)], &[
            ("lead", vec![on(0, 64), off(480, 64)]),
            ("fills", vec![on(480, 67), off(600, 67)]),
        ]);
        let (song, _) = import(&parse_midi(&bytes).unwrap(), &parse_map(LEAD).unwrap()).unwrap();
        let p = &song.phrases[song.order[0]];
        assert_eq!(p.cells[4][0].note, Some(67));
        assert_eq!(p.cells[4][0].fx, Some((b'V', 0)));
    }

    #[test]
    fn a_short_note_does_not_inherit_an_earlier_notes_sustain() {
        // A-4 at row 8 for 8 rows, then C-5 at row 10 for 1 row.
        let bytes = smf_raw(&[(0, 120)], &[("lead", vec![on(960, 69), off(1920, 69), on(1200, 72), off(1320, 72)])]);
        let map = parse_map("@song title=T bpm=auto\n@track midi=lead ch=PU1\n").unwrap();
        let (song, _) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        let p = &song.phrases[song.order[0]];
        assert_eq!(p.cells[10][0].note, Some(72));
        for r in 11..16 {
            assert!(!p.cells[r][0].hold && p.cells[r][0].note.is_none(), "row {} should be empty", r);
        }
        let l = crate::compile::lower(&song, None).unwrap();
        assert_eq!(l.module.songs[0].patterns[song.order[0]].rows[11][0], vec![viper_nsf::Event::Off]);
    }

    #[test]
    fn the_tempo_map_keeps_the_last_change_on_a_row_and_a_return_to_the_start() {
        // 120 → (100 then 140 on the same row) → 120 → 120 again.
        let bytes = smf_raw(&[(0, 120), (1920, 100), (1920, 140), (3840, 120), (5760, 120)], &[("lead", vec![on(0, 64), off(7680, 64)])]);
        let map = parse_map("@song title=T bpm=auto\n@track midi=lead ch=PU1\n").unwrap();
        let (song, rep) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        assert_eq!(song.bpm, 120);
        assert_eq!(song.tempo_map, vec![(16, 140), (32, 120)]);
        assert_eq!(rep.tempo_changes, 2);
    }

    #[test]
    fn a_midi_plays_at_120_until_its_first_tempo_event() {
        let bytes = smf_raw(&[(960, 150)], &[("lead", vec![on(0, 64), off(1920, 64)])]);
        let map = parse_map("@song title=T bpm=auto grid=32\n@track midi=lead ch=PU1\n").unwrap();
        let (song, _) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        assert_eq!(song.bpm, 240); // 120 × 2 rows per 16th
        assert_eq!(song.tempo_map, vec![(16, 300)]);
    }

    #[test]
    fn a_fixed_bpm_scales_the_midis_tempo_changes() {
        let bytes = smf_raw(&[(0, 100), (1920, 150)], &[("lead", vec![on(0, 64), off(3840, 64)])]);
        let map = parse_map("@song title=T bpm=200\n@track midi=lead ch=PU1\n").unwrap();
        let (song, rep) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        assert_eq!(song.bpm, 200);
        assert_eq!(song.tempo_map, vec![(16, 300)]);
        assert!(rep.warnings.iter().any(|w| w.contains("scaled")));
    }

    #[test]
    fn rows_are_measured_in_fractional_ticks() {
        // 1024 ticks per quarter would be 85 ticks per row at grid=48 with
        // integer division; a note 480 quarters in would then land ~2 rows
        // late. Rewrite the header's division to check.
        let mut bytes = smf_raw(&[(0, 120)], &[("lead", vec![on(1024 * 100, 64), off(1024 * 101, 64)])]);
        bytes[12..14].copy_from_slice(&1024u16.to_be_bytes());
        let map = parse_map("@song title=T bpm=auto grid=48\n@track midi=lead ch=PU1\n").unwrap();
        let (song, rep) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        assert_eq!(rep.rows, 1216); // row 1200 + 12 rows, rounded up to a phrase
        let (order, _) = song.flat_order();
        assert_eq!(song.phrases[order[1200 / 16]].cells[0][0].note, Some(64));
    }

    #[test]
    fn unmapped_drums_are_counted_and_two_drum_tracks_merge() {
        let bytes = smf_raw(&[(0, 120)], &[
            ("kit", vec![(0, vec![0x99, 36, 100]), (60, vec![0x89, 36, 0]), (0, vec![0x99, 39, 100]), (60, vec![0x89, 39, 0])]),
            ("perc", vec![(120, vec![0x99, 38, 100]), (180, vec![0x89, 38, 0])]),
        ]);
        let map = parse_map("@song title=T bpm=auto\n@track midi=kit drums=1\n@track midi=perc drums=1\n@drum 36 dpcm=0\n@drum 38 dpcm=1\n").unwrap();
        let (song, rep) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        let p = &song.phrases[song.order[0]];
        assert_eq!(p.cells[0][4].note, Some(60));
        assert_eq!(p.cells[1][4].note, Some(61));
        assert_eq!(rep.unmapped_drums.get(&39), Some(&1));
        assert!(rep.summary().contains("unmapped drums: 39×1"));
    }

    #[test]
    fn triangle_notes_above_b7_drop_an_octave() {
        let bytes = smf_raw(&[(0, 120)], &[("bass", vec![on(0, 110), off(120, 110)])]);
        let map = parse_map("@song title=T bpm=auto\n@track midi=bass ch=TRI\n").unwrap();
        let (song, rep) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        assert_eq!(song.phrases[song.order[0]].cells[0][2].note, Some(98));
        assert_eq!(rep.notes_clamped, 1);
    }

    #[test]
    fn a_malformed_vibrato_is_an_error() {
        assert!(parse_map("@song title=T\n@track midi=lead ch=PU1 vibrato=V4\n").is_err());
        assert!(parse_map("@song title=T\n@track midi=lead ch=PU1 vibrato=S42\n").is_err());
    }

    #[test]
    fn a_time_threshold_keeps_vibrato_off_short_notes_at_any_grid() {
        // 120 BPM at grid=96: a row is 900/480 = 1.875 frames. A quarter
        // (24 rows, 45 frames, ~750 ms) passes 270 ms; a 16th (6 rows, ~190
        // ms) does not, though it clears vibrato_min_rows=4.
        let bytes = smf_raw(&[(0, 120)], &[("lead", vec![on(0, 64), off(480, 64), on(480, 65), off(600, 65)])]);
        let map = parse_map("@song title=T bpm=auto grid=96\n@track midi=lead ch=PU1 vibrato=V42 vibrato_min_rows=4 vibrato_min_ms=270\n").unwrap();
        let (song, _) = import(&parse_midi(&bytes).unwrap(), &map).unwrap();
        let (order, _) = song.flat_order();
        let cell = |row: usize| song.phrases[order[row / 16]].cells[row % 16][0];
        assert_eq!(cell(0).fx, Some((b'V', 0x42)));
        assert_eq!(cell(24).note, Some(65));
        assert_eq!(cell(24).fx, Some((b'V', 0)));
    }

    #[test]
    fn an_outro_leaves_room_after_the_last_note() {
        // Last note ends at row 16 (one 120 BPM bar of 16ths, 7.5 frames a
        // row); a 1000 ms outro is 9 more rows, so the song runs to row 25
        // and rounds up to 32.
        let bytes = smf_raw(&[(0, 120)], &[("lead", vec![on(0, 64), off(1920, 64)])]);
        let plain = parse_map("@song title=T bpm=auto\n@track midi=lead ch=PU1\n").unwrap();
        let outro = parse_map("@song title=T bpm=auto outro=1000\n@track midi=lead ch=PU1\n").unwrap();
        let midi = parse_midi(&bytes).unwrap();
        assert_eq!(import(&midi, &plain).unwrap().1.rows, 16);
        assert_eq!(import(&midi, &outro).unwrap().1.rows, 32);
    }

    #[test]
    fn a_displaced_kick_outranks_a_hat_when_the_noise_priority_says_so() {
        // Kick + snare + hat on one row: the snare takes DPCM. Unlisted, the
        // kick only falls back to a free noise channel, so the hat stays;
        // listed ahead of the hat, the kick takes the noise channel.
        let bytes = smf_raw(&[(0, 120)], &[("drums", vec![
            (0, vec![0x99, 36, 100]), (60, vec![0x89, 36, 0]),
            (0, vec![0x99, 38, 100]), (60, vec![0x89, 38, 0]),
            (0, vec![0x99, 42, 100]), (60, vec![0x89, 42, 0]),
        ])]);
        let base = "@song title=T bpm=auto\n@track midi=drums drums=1\n@drum 36 dpcm=0\n@drum 38 dpcm=1\n@drum 42 noi=C-6/03\n@fallback 36 noi=C-2/05\n";
        let midi = parse_midi(&bytes).unwrap();
        let (song, rep) = import(&midi, &parse_map(&format!("{}@priority dpcm=38,36 noi=42\n", base)).unwrap()).unwrap();
        let c = song.phrases[song.order[0]].cells[0];
        assert_eq!((c[4].note, c[3].note), (Some(61), Some(84)));
        assert_eq!((rep.drum_fallbacks, rep.drum_dropped), (0, 1));
        let (song, rep) = import(&midi, &parse_map(&format!("{}@priority dpcm=38,36 noi=36,42\n", base)).unwrap()).unwrap();
        let c = song.phrases[song.order[0]].cells[0];
        assert_eq!((c[4].note, c[3].note, c[3].instr), (Some(61), Some(36), 5));
        assert_eq!((rep.drum_fallbacks, rep.drum_dropped), (1, 0));
    }
}
