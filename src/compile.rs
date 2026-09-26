//! Stage 18: lower a viper [`Song`] to the viper-nsf IR and emit an NSF.
//!
//! The mapping from the tracker grid to driver events:
//!
//! * A cell with a note gates the channel on for that step; the first empty
//!   step afterwards releases it — exactly what the internal synth does. A
//!   hold cell (`===`) emits nothing, so the note keeps sounding.
//! * Instrument and volume changes are emitted only when they differ from
//!   the stream's last value (tracked per pattern so patterns stay
//!   order-independent).
//! * Effect column letters: `Rxx` retrig every xx frames, `Dxx` duty,
//!   `Sxx` slide speed, `Vdr` vibrato depth/rate, `Axy` arpeggio, `E00`
//!   envelope reset.
//! * PU notes index the period table as MIDI − 24; TRI adds an octave;
//!   NOI maps pitch to the 16 noise periods; DPCM maps C-4.. to samples.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use viper_nsf::{Channel, DpcmSample, Driver, Envelope, Event, Expansion, Instrument as NsfInstrument, Module, Pattern, Song as NsfSong};

use crate::{dpcm, Instrument, Song, CHANNELS, INSTRUMENTS, STEPS_PER_PHRASE};

/// NES noise period index for a MIDI note: higher note = brighter.
/// C-2 (36) and below → 15 (rumble), C-7 (96) and above → 0 (hiss).
pub fn noise_period_index(note: u8) -> u8 {
    (15 - ((note as i32 - 36) / 4).clamp(0, 15)) as u8
}

/// Quantize viper's continuous duty to the 2A03's four settings.
pub fn nes_duty(duty: f32) -> u8 {
    if duty < 0.19 { 0 } else if duty < 0.375 { 1 } else if duty < 0.625 { 2 } else { 3 }
}

fn lower_instrument(inst: &Instrument) -> NsfInstrument {
    NsfInstrument {
        duty: Some(nes_duty(inst.duty)),
        envelope: Some(Envelope::from_adsr(inst.attack_ms, inst.decay_ms, inst.sustain, inst.release_ms, inst.volume)),
    }
}

pub struct Lowered {
    pub module: Module,
    pub warnings: Vec<String>,
    /// Mid-song tempo changes lowered to Speed events.
    pub tempo_changes: usize,
}

/// Lower a song. `base_dir` resolves `@dpcm` sample paths.
/// Pack runs of consecutive order entries into longer patterns. The
/// driver reads rows-per-pattern from the header and keeps state across
/// rows and patterns alike, so a bar of six 16-row phrases plays the
/// same as one 96-row pattern; what changes is the order list, which
/// costs ten bytes an entry and was most of a fine-grid song's data.
/// Longer patterns share fewer streams, though, so which run length `k`
/// is smallest depends on the song; the compiler tries each. A `k` that
/// does not divide both the order and the loop point leaves the song as
/// it is. Packed patterns are deduplicated.
fn pack_patterns(patterns: Vec<Pattern>, order: Vec<usize>, loop_pos: usize, k: usize) -> (Vec<Pattern>, Vec<usize>, usize, u8) {
    if k < 2 || order.len() < k || order.len() % k != 0 || loop_pos % k != 0 || STEPS_PER_PHRASE * k > 255 {
        return (patterns, order, loop_pos, STEPS_PER_PHRASE as u8);
    }
    let mut packed: Vec<Pattern> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut new_order = Vec::with_capacity(order.len() / k);
    for group in order.chunks(k) {
        let mut rows = Vec::with_capacity(STEPS_PER_PHRASE * k);
        for &pi in group {
            rows.extend(patterns[pi].rows.iter().cloned());
        }
        let key = format!("{:?}", rows);
        let idx = *index.entry(key).or_insert_with(|| {
            packed.push(Pattern { rows: rows.clone() });
            packed.len() - 1
        });
        new_order.push(idx);
    }
    (packed, new_order, loop_pos / k, (STEPS_PER_PHRASE * k) as u8)
}

pub fn lower(song: &Song, base_dir: Option<&Path>) -> Result<Lowered> {
    lower_with(song, base_dir, 1)
}

/// `pack` > 1 runs that many consecutive phrases together into longer
/// patterns (see `pack_patterns`); the compiler asks for it only when a
/// song's data would otherwise run past $C000, so ordinary songs keep
/// their exact register logs.
pub fn lower_with(song: &Song, base_dir: Option<&Path>, pack: usize) -> Result<Lowered> {
    let mut warnings: Vec<String> = Vec::new();
    let mut unknown_fx: BTreeSet<char> = BTreeSet::new();
    let mut low_notes = 0usize;

    // samples
    let mut samples: Vec<DpcmSample> = Vec::new();
    if song.samples.is_empty() {
        for s in dpcm::default_bank() {
            samples.push(DpcmSample { name: s.name.to_string(), data: dpcm::encode_dmc(&s.wave), rate: dpcm::RATE_INDEX, loop_: false });
        }
    } else {
        for r in &song.samples {
            let p = match base_dir {
                Some(d) if r.path.is_relative() => d.join(&r.path),
                _ => r.path.clone(),
            };
            let data = std::fs::read(&p).with_context(|| format!("@dpcm {}: read {}", r.name, p.display()))?;
            samples.push(DpcmSample { name: r.name.clone(), data, rate: r.rate, loop_: false });
        }
        let aligned: usize = samples.iter().map(|s| (s.data.len() + 63) & !63).sum();
        if aligned > 14 * 1024 {
            warnings.push(format!("DPCM samples take {} bytes of the 16 KB window; under 2 KB left for song data past $C000", aligned));
        }
    }

    let instruments: Vec<NsfInstrument> = song.instruments.iter().map(lower_instrument).collect();

    let mut patterns = Vec::with_capacity(song.phrases.len());
    for (pi, phrase) in song.phrases.iter().enumerate() {
        let mut pat = Pattern::new(STEPS_PER_PHRASE);
        for ch in 0..CHANNELS {
            let mut cur_instr: Option<u8> = None;
            let mut cur_vol: Option<u8> = None;
            let mut sounding = false;
            // Stage 23 polymeter: a channel shorter than the phrase cycles
            // inside it; the NSF gets the unrolled result.
            let len = (song.channel_length[ch].max(1) as usize).min(STEPS_PER_PHRASE);
            for step in 0..STEPS_PER_PHRASE {
                let cell = phrase.cells[step % len][ch];
                let ev = &mut pat.rows[step][ch];
                if cell.hold {
                    // === : nothing happens, the note keeps sounding. On row 0
                    // this also skips the defensive Off, which is how a note
                    // holds across a phrase boundary.
                    continue;
                }
                match cell.note {
                    Some(n) => {
                        let instr = cell.instr.min((INSTRUMENTS - 1) as u8);
                        if cur_instr != Some(instr) && ch != 4 {
                            ev.push(Event::Instr(instr));
                            cur_instr = Some(instr);
                        }
                        let vol = if cell.vol == 0 { 15 } else { cell.vol.min(15) };
                        if cur_vol != Some(vol) && ch != 4 {
                            ev.push(Event::Vol(vol));
                            cur_vol = Some(vol);
                        }
                        if let Some((cmd, p)) = cell.fx {
                            match cmd.to_ascii_uppercase() {
                                b'R' => ev.push(Event::Retrig(p)),
                                b'D' => ev.push(Event::Duty(p & 3)),
                                b'S' => ev.push(Event::Slide(p)),
                                b'V' => ev.push(Event::Vibrato { depth: p >> 4, rate: p & 15 }),
                                b'A' => ev.push(Event::Arp { x: p >> 4, y: p & 15 }),
                                b'E' => ev.push(Event::EnvReset),
                                c => { unknown_fx.insert(c as char); }
                            }
                        }
                        let idx: u8 = match ch {
                            0 | 1 => {
                                if n < 33 { low_notes += 1; }
                                (n as i32 - 24).clamp(0, 95) as u8
                            }
                            2 => (n as i32 - 24 + 12).clamp(0, 95) as u8,
                            3 => noise_period_index(n),
                            _ => {
                                let id = dpcm::note_to_sample(n);
                                if id >= samples.len() {
                                    warnings.push(format!("phrase {:02X} step {:02X}: DPCM note {} maps to sample {} but only {} exist", pi, step, n, id, samples.len()));
                                }
                                id.min(samples.len().saturating_sub(1)) as u8
                            }
                        };
                        ev.push(Event::Note(idx));
                        sounding = ch != 4;
                    }
                    None => {
                        if sounding || (step == 0 && ch != 4) {
                            ev.push(Event::Off);
                            sounding = false;
                        }
                    }
                }
            }
        }
        patterns.push(pat);
    }

    let (flat_order, flat_loop) = song.flat_order();
    let (order, loop_pos) = if flat_order.is_empty() {
        warnings.push("no order list; playing all phrases in index order".into());
        ((0..song.phrases.len()).collect::<Vec<usize>>(), 0)
    } else {
        (flat_order, flat_loop)
    };
    if song.has_groove() {
        warnings.push("@groove is synth-only; the driver's row clock is fixed, so the NSF plays straight".into());
    }
    if low_notes > 0 {
        warnings.push(format!("{} pulse notes below A-1 clamp to the lowest 2A03 period", low_notes));
    }
    for c in unknown_fx {
        warnings.push(format!("effect `{}` has no NSF meaning; ignored", c));
    }

    let (patterns, order, tempo_changes) = lower_tempo_map(song, patterns, order, loop_pos, &mut warnings)?;

    let title = if song.title.is_empty() { "viper".to_string() } else { song.title.clone() };
    let (patterns, order, loop_pos, rows_per_pattern) = pack_patterns(patterns, order, loop_pos, pack);
    let nsf_song = NsfSong {
        title,
        frames_per_row: NsfSong::frames_per_row_for_bpm(song.bpm as f64),
        rows_per_pattern,
        patterns,
        order,
        loop_pos,
        instruments,
        samples,
    };
    let _ = Channel::Pu1; // keep the channel enum referenced for expansion work
    Ok(Lowered {
        module: Module {
            songs: vec![nsf_song],
            album: String::new(),
            artist: song.artist.clone(),
            copyright: song.copyright.clone(),
            expansion: if song.expansion { Expansion::Vrc6 } else { Expansion::None },
        },
        warnings,
        tempo_changes,
    })
}

/// `@tempo` → `Event::Speed` on channel 0 of the row it lands on.
///
/// Tempo rows are absolute rows of the flattened order, but a phrase can be
/// used at several places and a change belongs to one of them, so every
/// order entry that carries a change gets its own copy of its pattern. The
/// loop target also gets the tempo in effect there, or the second pass
/// would play at whatever tempo the song ended on.
fn lower_tempo_map(song: &Song, mut patterns: Vec<Pattern>, mut order: Vec<usize>, loop_pos: usize, warnings: &mut Vec<String>) -> Result<(Vec<Pattern>, Vec<usize>, usize)> {
    if song.tempo_map.is_empty() {
        return Ok((patterns, order, 0));
    }
    let speed = |bpm: u16| NsfSong::speed_8_8(NsfSong::frames_per_row_for_bpm(bpm as f64)).with_context(|| format!("@tempo {} BPM", bpm));
    let mut at: BTreeMap<usize, BTreeMap<usize, u16>> = BTreeMap::new(); // order index -> step -> speed
    let mut placed = 0usize;
    for &(row, bpm) in &song.tempo_map {
        let idx = row / STEPS_PER_PHRASE;
        if idx >= order.len() {
            warnings.push(format!("@tempo at row {} is past the end of the song; ignored", row));
            continue;
        }
        at.entry(idx).or_default().insert(row % STEPS_PER_PHRASE, speed(bpm)?);
        placed += 1;
    }
    if loop_pos < order.len() {
        let lp = loop_pos * STEPS_PER_PHRASE;
        let bpm = song.tempo_map.iter().filter(|t| t.0 <= lp).last().map(|t| t.1).unwrap_or(song.bpm);
        at.entry(loop_pos).or_default().entry(0).or_insert(speed(bpm)?);
    }
    for (idx, steps) in at {
        let mut pat = patterns[order[idx]].clone();
        for (step, v) in steps {
            pat.rows[step][0].insert(0, Event::Speed(v));
        }
        patterns.push(pat);
        order[idx] = patterns.len() - 1;
    }
    Ok((patterns, order, placed))
}

pub struct Compiled {
    pub nsf: Vec<u8>,
    pub warnings: Vec<String>,
    pub data_bytes: usize,
    pub sample_bytes: usize,
    pub total_frames: u32,
    pub frames_per_row: f64,
}

pub fn compile(song: &Song, driver: &Driver, base_dir: Option<&Path>) -> Result<Compiled> {
    let lowered = lower(song, base_dir)?;
    let out = viper_nsf::emit(&lowered.module, driver)?;
    let s = &lowered.module.songs[0];
    let mut warnings = lowered.warnings;
    warnings.extend(out.warnings);
    Ok(Compiled {
        nsf: out.nsf,
        warnings,
        data_bytes: out.data_bytes,
        sample_bytes: out.sample_bytes,
        total_frames: s.total_frames(),
        frames_per_row: s.frames_per_row,
    })
}

/// Resolve the song's `@driver` paths (relative to the `.vip`) and load it.
pub fn load_song_driver(song: &Song, base_dir: Option<&Path>) -> Result<Driver> {
    let (bin, sym) = song.driver.as_ref().context("song has no @driver directive")?;
    let resolve = |p: &Path| match base_dir {
        Some(d) if p.is_relative() => d.join(p),
        _ => p.to_path_buf(),
    };
    Driver::load(&resolve(bin), &resolve(sym))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_mapping_is_monotonic() {
        assert_eq!(noise_period_index(36), 15);
        assert_eq!(noise_period_index(60), 9);
        assert_eq!(noise_period_index(96), 0);
        assert_eq!(noise_period_index(120), 0);
    }

    #[test]
    fn lowering_emits_instr_vol_note_and_off() {
        let mut song = Song::default();
        song.phrases[0].cells[0][0] = crate::Cell { note: Some(64), instr: 1, vol: 0, fx: None, hold: false };
        song.phrases[0].cells[2][0] = crate::Cell { note: Some(66), instr: 1, vol: 8, fx: Some((b'V', 0x63)), hold: false };
        let l = lower(&song, None).unwrap();
        let rows = &l.module.songs[0].patterns[0].rows;
        assert_eq!(rows[0][0], vec![Event::Instr(1), Event::Vol(15), Event::Note(40)]);
        assert_eq!(rows[1][0], vec![Event::Off]);
        assert_eq!(rows[2][0], vec![Event::Vol(8), Event::Vibrato { depth: 6, rate: 3 }, Event::Note(42)]);
        assert_eq!(rows[3][0], vec![Event::Off]);
        // other channels: an Off at row 0 only
        assert_eq!(rows[0][1], vec![Event::Off]);
        assert!(rows[1][1].is_empty());
        // DPCM never gets Off
        assert!(rows[0][4].is_empty());
        assert_eq!(l.module.songs[0].samples.len(), 3);
    }

    #[test]
    fn the_tempo_map_lowers_to_speed_events_on_its_own_order_entry() {
        let mut song = Song::default();
        song.bpm = 150;
        song.phrases[0].cells[0][0] = crate::Cell { note: Some(64), ..Default::default() };
        song.order = vec![0, 0];
        song.tempo_map = vec![(8, 300)];
        let l = lower(&song, None).unwrap();
        let s = &l.module.songs[0];
        assert_eq!(l.tempo_changes, 1);
        // Order entry 0 got its own copy; entry 1 still plays the original.
        assert_ne!(s.order[0], s.order[1]);
        let first = &s.patterns[s.order[0]].rows;
        assert_eq!(first[8][0], vec![Event::Speed(768)]);
        // The loop target resets to the tempo in effect there (the initial one).
        assert_eq!(first[0][0][0], Event::Speed(1536));
        assert!(s.patterns[s.order[1]].rows.iter().all(|r| r[0].iter().all(|e| !matches!(e, Event::Speed(_)))));
        // 8×6 + 8×3, then a second pass entirely at 3.0.
        assert_eq!(s.total_frames(), 48 + 24 + 48);
    }

    #[test]
    fn a_tempo_too_fast_for_the_row_clock_is_an_error() {
        let mut song = Song::default();
        song.bpm = 150;
        song.tempo_map = vec![(4, 1000)];
        assert!(lower(&song, None).is_err());
    }
}
