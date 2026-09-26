//! Serialize a [`Module`] against a [`Driver`] into a complete NSF.
//!
//! Image layout ($8000-based, single 32 KB bank, no bankswitching):
//!
//! ```text
//! $8000  driver.bin
//!        song_table: N words
//!        per song: header, order list, instrument table, envelopes,
//!                  DPCM table, channel streams (deduplicated)
//! $C000  DPCM sample data, 64-byte aligned, 16n+1 bytes each
//! ```

use crate::ir::*;
use crate::Driver;
use anyhow::{bail, Result};
use std::collections::HashMap;

const OP_OFF: u8 = 0x60;
const OP_VOL: u8 = 0x61;
const OP_DUTY: u8 = 0x62;
const OP_INSTR: u8 = 0x63;
const OP_RETRIG: u8 = 0x64;
const OP_SLIDE: u8 = 0x65;
const OP_VIBRATO: u8 = 0x66;
const OP_ARP: u8 = 0x67;
const OP_ENV_RESET: u8 = 0x68;
const OP_SPEED: u8 = 0x69;
const OP_ROW_END: u8 = 0x80;

const DPCM_BASE: usize = 0xC000;
const IMAGE_END: usize = 0x10000;

#[derive(Debug)]
pub struct EmitResult {
    pub nsf: Vec<u8>,
    /// The same image as NSFe: per-track titles (`tlbl`), play times and
    /// fades (`time`/`fade`), and the `auth` block. NSFPlay, Mesen and
    /// flash-cart menus show a real track list from this.
    pub nsfe: Vec<u8>,
    /// Bytes of song data (everything after the driver, before samples).
    pub data_bytes: usize,
    pub sample_bytes: usize,
    /// Song data ran past the DPCM area at $C000. Still a valid NSF, but
    /// a cartridge that banks the image below $C000 cannot carry it.
    pub spilled: bool,
    pub warnings: Vec<String>,
}

fn chunk(out: &mut Vec<u8>, id: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(id);
    out.extend_from_slice(body);
}

/// Build an NSFe container around `image` (the bytes after the 128-byte
/// NSF header). Play time per track = intro + two loops; fade 3 s.
fn build_nsfe(module: &Module, driver: &Driver, image: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(image.len() + 512);
    out.extend_from_slice(b"NSFE");
    let mut info = Vec::new();
    info.extend_from_slice(&driver.load.to_le_bytes());
    info.extend_from_slice(&driver.init.to_le_bytes());
    info.extend_from_slice(&driver.play.to_le_bytes());
    info.push(0); // NTSC
    // From the driver, not the song: the header describes what the file's
    // code actually drives. `emit` has already refused any song asking for
    // more than the driver declares.
    info.push(driver.expansion);
    info.push(module.songs.len() as u8);
    info.push(0); // starting track (0-based)
    chunk(&mut out, b"INFO", &info);
    chunk(&mut out, b"DATA", image);
    let mut auth = Vec::new();
    let title = if module.songs.len() == 1 { module.songs[0].title.as_str() } else { module.album.as_str() };
    for s in [title, module.artist.as_str(), module.copyright.as_str(), "viper"] {
        auth.extend_from_slice(s.as_bytes());
        auth.push(0);
    }
    chunk(&mut out, b"auth", &auth);
    let mut tlbl = Vec::new();
    let mut time = Vec::new();
    let mut fade = Vec::new();
    for s in &module.songs {
        tlbl.extend_from_slice(s.title.as_bytes());
        tlbl.push(0);
        let (intro, looped) = s.intro_and_loop_frames();
        let ms = ((intro + looped * 2) as f64 / 60.0988 * 1000.0) as i32;
        time.extend_from_slice(&ms.to_le_bytes());
        fade.extend_from_slice(&3000i32.to_le_bytes());
    }
    chunk(&mut out, b"tlbl", &tlbl);
    chunk(&mut out, b"time", &time);
    chunk(&mut out, b"fade", &fade);
    chunk(&mut out, b"NEND", &[]);
    out
}

fn encode_event(e: &Event, out: &mut Vec<u8>) {
    match *e {
        Event::Note(n) => out.push(n.min(0x5F)),
        Event::Off => out.push(OP_OFF),
        Event::Vol(v) => out.extend([OP_VOL, v.min(15)]),
        Event::Duty(d) => out.extend([OP_DUTY, d & 3]),
        Event::Instr(i) => out.extend([OP_INSTR, i]),
        Event::Retrig(r) => out.extend([OP_RETRIG, r]),
        Event::Slide(s) => out.extend([OP_SLIDE, s]),
        Event::Vibrato { depth, rate } => out.extend([OP_VIBRATO, (depth.min(15) << 4) | rate.min(15)]),
        Event::Arp { x, y } => out.extend([OP_ARP, (x.min(15) << 4) | y.min(15)]),
        Event::EnvReset => out.push(OP_ENV_RESET),
        Event::Speed(v) => out.extend([OP_SPEED, (v & 0xFF) as u8, (v >> 8) as u8]),
    }
}

/// Encode one channel's rows of a pattern into a stream. Events must be
/// ordered so state changes precede notes; the caller (lowering) owns
/// that. Empty rows compress into the previous ROW_END's skip count.
pub fn encode_stream(rows: &[Vec<Event>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        for e in &rows[i] {
            encode_event(e, &mut out);
        }
        // count following empty rows (max 63 per ROW_END)
        let mut skip = 0usize;
        while i + 1 + skip < rows.len() && rows[i + 1 + skip].is_empty() && skip < 63 {
            skip += 1;
        }
        out.push(OP_ROW_END | skip as u8);
        i += 1 + skip;
    }
    out
}

fn fixed_8_8(frames: f64) -> Result<(u8, u8)> {
    let fixed = Song::speed_8_8(frames)?;
    Ok(((fixed & 0xFF) as u8, (fixed >> 8) as u8))
}

/// The image under construction. Song data is appended sequentially; when
/// it would run into $C000 the DPCM sample area is placed there first and
/// data continues after it, so a 32 KB image can hold ~28 KB of songs.
struct Layout {
    base: usize,
    image: Vec<u8>,
    blobs: Vec<Vec<u8>>,
    blob_addr: Vec<usize>,
    samples_placed: bool,
    spilled: bool,
}

impl Layout {
    fn end(&self) -> usize {
        self.base + self.image.len()
    }
    fn place_samples(&mut self) -> Result<()> {
        if self.samples_placed || self.blobs.is_empty() {
            return Ok(());
        }
        if self.end() > DPCM_BASE {
            bail!("song data reaches ${:04X}, past the DPCM area at $C000", self.end());
        }
        self.image.resize(DPCM_BASE - self.base, 0);
        for (i, blob) in self.blobs.iter().enumerate() {
            let off = self.blob_addr[i] - self.base;
            if self.image.len() < off {
                self.image.resize(off, 0);
            }
            self.image.extend_from_slice(blob);
        }
        self.samples_placed = true;
        Ok(())
    }
    /// Append `bytes` as one object that must not straddle the sample area.
    fn place(&mut self, bytes: &[u8]) -> Result<usize> {
        if !self.samples_placed && !self.blobs.is_empty() && self.end() + bytes.len() > DPCM_BASE {
            self.place_samples()?;
        }
        if self.end() + bytes.len() > IMAGE_END {
            bail!("song data exceeds the 32 KB image (needs ${:04X})", self.end() + bytes.len());
        }
        if self.samples_placed && !bytes.is_empty() {
            self.spilled = true;
        }
        let addr = self.end();
        self.image.extend_from_slice(bytes);
        Ok(addr)
    }
    fn patch16(&mut self, addr: usize, value: usize) {
        let off = addr - self.base;
        self.image[off] = (value & 0xFF) as u8;
        self.image[off + 1] = (value >> 8) as u8;
    }
}

pub fn emit(module: &Module, driver: &Driver) -> Result<EmitResult> {
    if module.songs.is_empty() {
        bail!("module has no songs");
    }
    if module.songs.len() > 255 {
        bail!("NSF holds at most 255 songs");
    }
    // Nothing warns here any more: the one warning this function had — the
    // expansion header set anyway — became a hard error, because a warning
    // could not stop a file that lied about itself from being written. The
    // field stays on EmitResult so callers keep working and future emitter
    // warnings have somewhere to go.
    let warnings = Vec::new();
    let base = driver.load as usize;

    // --- DPCM samples: collect across songs, dedupe by content ---
    let mut sample_blobs: Vec<Vec<u8>> = Vec::new();
    let mut sample_index: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut song_sample_map: Vec<Vec<usize>> = Vec::new();
    for song in &module.songs {
        let mut map = Vec::new();
        for s in &song.samples {
            let mut data = s.data.clone();
            if data.is_empty() {
                data.push(0x55);
            }
            let want = (data.len() - 1).div_ceil(16) * 16 + 1;
            data.resize(want, 0x55);
            if data.len() > 0xFF1 {
                bail!("DPCM sample `{}` is {} bytes; max is 4081", s.name, data.len());
            }
            let idx = *sample_index.entry(data.clone()).or_insert_with(|| {
                sample_blobs.push(data);
                sample_blobs.len() - 1
            });
            map.push(idx);
        }
        song_sample_map.push(map);
    }
    let mut sample_addr: Vec<usize> = Vec::new();
    let mut cursor = DPCM_BASE;
    for blob in &sample_blobs {
        cursor = (cursor + 63) & !63;
        sample_addr.push(cursor);
        cursor += blob.len();
    }
    if cursor > IMAGE_END {
        bail!("DPCM samples need {} bytes at $C000; only 16384 available", cursor - DPCM_BASE);
    }
    let sample_bytes = if sample_blobs.is_empty() { 0 } else { cursor - DPCM_BASE };

    let mut lay = Layout { base, image: driver.bin.clone(), blobs: sample_blobs.clone(), blob_addr: sample_addr.clone(), samples_placed: false, spilled: false };
    debug_assert_eq!(lay.end(), driver.song_table as usize);

    // --- song table ---
    let table_at = lay.place(&vec![0u8; 2 * module.songs.len()])?;
    let mut data_bytes = 2 * module.songs.len();

    for (si, song) in module.songs.iter().enumerate() {
        if song.order.is_empty() {
            bail!("song {} has an empty order list", si);
        }
        if song.order.len() > 65535 {
            bail!("song {}: order list longer than 65535", si);
        }
        if song.loop_pos >= song.order.len() {
            bail!("song {}: loop position {} is past the order list", si, song.loop_pos);
        }
        if song.rows_per_pattern == 0 {
            bail!("song {}: rows_per_pattern is 0", si);
        }
        for (pi, p) in song.patterns.iter().enumerate() {
            if p.rows.len() != song.rows_per_pattern as usize {
                bail!("song {}: pattern {} has {} rows, expected {}", si, pi, p.rows.len(), song.rows_per_pattern);
            }
        }
        for &o in &song.order {
            if o >= song.patterns.len() {
                bail!("song {}: order references pattern {} but there are {}", si, o, song.patterns.len());
            }
        }
        if driver.abi < 2 && song.patterns.iter().any(|p| p.rows.iter().any(|r| r.iter().any(|c| c.iter().any(|e| matches!(e, Event::Speed(_)))))) {
            bail!("song {}: mid-song tempo changes need a driver of ABI v2 or newer", si);
        }
        if song.instruments.len() > 64 {
            bail!("song {}: more than 64 instruments", si);
        }

        // header + order list as one object (the driver indexes into it).
        // ABI v3 widened the order length and loop position to 16 bits,
        // which moved the two pointers and the start of the order list.
        let wide = driver.abi >= 3;
        let hdr_len = if wide { 11 } else { 9 };
        let (sp_lo, sp_hi) = fixed_8_8(song.frames_per_row)?;
        if !wide && song.order.len() > 255 {
            bail!("song {}: order list of {} entries needs a driver of ABI v3 or newer", si, song.order.len());
        }
        let mut header = if wide {
            vec![sp_lo, sp_hi, song.rows_per_pattern,
                 (song.order.len() & 0xFF) as u8, (song.order.len() >> 8) as u8,
                 (song.loop_pos & 0xFF) as u8, (song.loop_pos >> 8) as u8,
                 0, 0, 0, 0]
        } else {
            vec![sp_lo, sp_hi, song.rows_per_pattern, song.order.len() as u8, song.loop_pos as u8, 0, 0, 0, 0]
        };
        header.resize(hdr_len + 10 * song.order.len(), 0);
        let song_addr = lay.place(&header)?;
        lay.patch16(table_at + 2 * si, song_addr);
        data_bytes += header.len();

        // envelopes + instrument table
        let mut env_addr: Vec<Option<usize>> = Vec::new();
        for ins in &song.instruments {
            match &ins.envelope {
                Some(env) => {
                    if env.values.is_empty() || env.values.len() > 252 {
                        bail!("song {}: envelope length {} out of range 1..=252", si, env.values.len());
                    }
                    let enc = env.encode();
                    data_bytes += enc.len();
                    env_addr.push(Some(lay.place(&enc)?));
                }
                None => env_addr.push(None),
            }
        }
        let mut itab = Vec::new();
        for (i, ins) in song.instruments.iter().enumerate() {
            let e = env_addr[i].unwrap_or(0);
            itab.extend([ins.duty.map(|d| d & 3).unwrap_or(0xFF), (e & 0xFF) as u8, (e >> 8) as u8, 0]);
        }
        if song.instruments.is_empty() {
            itab.extend([0xFF, 0, 0, 0]);
        }
        let instr_table = lay.place(&itab)?;
        data_bytes += itab.len();

        // dpcm table
        let mut dtab = Vec::new();
        for (k, s) in song.samples.iter().enumerate() {
            let gi = song_sample_map[si][k];
            let addr = sample_addr[gi];
            let len = sample_blobs[gi].len();
            let rate = (s.rate & 0x0F) | if s.loop_ { 0x40 } else { 0 };
            dtab.extend([rate, ((addr - 0xC000) >> 6) as u8, ((len - 1) >> 4) as u8, 0]);
        }
        if song.samples.is_empty() {
            dtab.extend([0x0F, 0, 0, 0]);
        }
        let dpcm_table = lay.place(&dtab)?;
        data_bytes += dtab.len();
        lay.patch16(song_addr + hdr_len - 4, instr_table);
        lay.patch16(song_addr + hdr_len - 2, dpcm_table);

        // streams, deduplicated by content
        let mut stream_addr: HashMap<Vec<u8>, usize> = HashMap::new();
        let mut pattern_streams: Vec<[usize; 5]> = Vec::new();
        for p in &song.patterns {
            let mut addrs = [0usize; 5];
            for (ci, _) in CHANNELS.iter().enumerate() {
                let rows: Vec<Vec<Event>> = p.rows.iter().map(|r| r[ci].clone()).collect();
                let bytes = encode_stream(&rows);
                let a = match stream_addr.get(&bytes) {
                    Some(&a) => a,
                    None => {
                        let a = lay.place(&bytes)?;
                        data_bytes += bytes.len();
                        stream_addr.insert(bytes, a);
                        a
                    }
                };
                addrs[ci] = a;
            }
            pattern_streams.push(addrs);
        }
        for (oi, &pi) in song.order.iter().enumerate() {
            for ci in 0..5 {
                lay.patch16(song_addr + hdr_len + oi * 10 + ci * 2, pattern_streams[pi][ci]);
            }
        }
    }
    lay.place_samples()?;
    let image = lay.image;
    if image.len() > 0x8000 {
        bail!("image is {} bytes; max 32768", image.len());
    }
    // The song asks; the driver decides. Setting the header bit anyway used to
    // produce a file claiming a chip that nothing in it ever writes to — and
    // nothing downstream could catch it, because the header was the only claim
    // and it was self-consistent. Refusing is what makes "an NSF's expansion
    // byte is backed by code" mechanically true.
    let want = module.expansion.nsf_bits();
    if want & !driver.expansion != 0 {
        bail!(
            "song requests expansion ${:02X} but the linked driver (ABI v{}) declares ${:02X}; \
             the NSF header would claim a chip nothing writes to. Link a driver built with that \
             chip, or set `expansion=none`.",
            want, driver.abi, driver.expansion,
        );
    }

    let title = if module.songs.len() == 1 || module.album.is_empty() { module.songs[0].title.as_str() } else { module.album.as_str() };
    let header = viper_nsf_header(
        driver.load,
        driver.init,
        driver.play,
        module.songs.len() as u8,
        title,
        &module.artist,
        &module.copyright,
        driver.expansion,
    );
    let mut nsf = Vec::with_capacity(128 + image.len());
    nsf.extend_from_slice(&header);
    nsf.extend_from_slice(&image);
    let nsfe = build_nsfe(module, driver, &image);
    let spilled = lay.spilled;
    Ok(EmitResult { nsf, nsfe, data_bytes, sample_bytes, spilled, warnings })
}

fn viper_nsf_header(load: u16, init: u16, play: u16, songs: u8, name: &str, artist: &str, copyright: &str, expansion: u8) -> [u8; 128] {
    let mut h = [0u8; 128];
    h[0..5].copy_from_slice(b"NESM\x1A");
    h[5] = 1;
    h[6] = songs;
    h[7] = 1;
    h[8..10].copy_from_slice(&load.to_le_bytes());
    h[10..12].copy_from_slice(&init.to_le_bytes());
    h[12..14].copy_from_slice(&play.to_le_bytes());
    let put = |h: &mut [u8; 128], o: usize, s: &str| {
        let b = s.as_bytes();
        let n = b.len().min(31);
        h[o..o + n].copy_from_slice(&b[..n]);
    };
    put(&mut h, 0x0E, name);
    put(&mut h, 0x2E, artist);
    put(&mut h, 0x4E, copyright);
    // 16639 us: the NES's real NTSC frame (60.0988 Hz), which the cartridge
    // runs at and every frame count in viper assumes. The customary 16666
    // (60.00 Hz) plays 0.16% slow and drifts ~0.4 s from the frame clock
    // over a four-minute song.
    h[0x6E..0x70].copy_from_slice(&16639u16.to_le_bytes());
    h[0x78..0x7A].copy_from_slice(&0x4E20u16.to_le_bytes());
    h[0x7B] = expansion;
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_compresses_empty_rows() {
        let rows: Vec<Vec<Event>> = vec![vec![Event::Instr(0), Event::Note(40)], vec![], vec![], vec![Event::Off]];
        assert_eq!(encode_stream(&rows), vec![0x63, 0, 40, 0x82, 0x60, 0x80]);
        let empty: Vec<Vec<Event>> = vec![vec![]; 16];
        assert_eq!(encode_stream(&empty), vec![0x8F]);
    }

    #[test]
    fn adsr_envelope_shape() {
        let e = Envelope::from_adsr(0, 100, 0.5, 50, 1.0);
        assert_eq!(e.values[0], 15);
        let lp = e.loop_point.unwrap() as usize;
        assert_eq!(e.values[lp], 8);
        assert_eq!(*e.values.last().unwrap(), 0);
        assert!(e.release_point.unwrap() as usize > lp);
        let silent = Envelope::from_adsr(0, 60, 0.0, 20, 0.6);
        assert_eq!(silent.loop_point, None);
        assert_eq!(silent.values[0], 9);
    }

    #[test]
    fn layout_wraps_song_data_around_the_sample_area() {
        let mut lay = Layout { base: 0x8000, image: vec![0; 0x3FF0], blobs: vec![vec![0x55; 17]], blob_addr: vec![0xC000], samples_placed: false, spilled: false };
        // 32 bytes no longer fit before $C000: samples go down first, data after.
        let a = lay.place(&[1u8; 32]).unwrap();
        assert!(lay.samples_placed);
        assert_eq!(a, 0xC000 + 17);
        assert_eq!(lay.image[0xC000 - 0x8000], 0x55);
        assert_eq!(lay.image[a - 0x8000], 1);
    }

    #[test]
    fn fixed_point_speed() {
        assert_eq!(fixed_8_8(4.5).unwrap(), (0x80, 0x04));
        assert!(fixed_8_8(0.9).is_err());
    }
    /// A minimal driver stub: the emitter only needs the four symbols and a
    /// blob whose length puts `song_table` right after it.
    fn stub_driver(expansion: u8) -> Driver {
        let bin = vec![0x60u8; 16]; // RTS padding, never executed here
        let mut sym = std::collections::HashMap::new();
        // Whatever ABI viper currently speaks; this stub only needs to link.
        sym.insert("DRIVER_ABI_VERSION".to_string(), crate::DRIVER_ABI_VERSION);
        sym.insert("driver_init".to_string(), 0x8000);
        sym.insert("driver_play".to_string(), 0x8008);
        sym.insert("song_table".to_string(), 0x8000 + bin.len() as u32);
        if expansion != 0 {
            sym.insert("DRIVER_EXPANSION".to_string(), expansion as u32);
        }
        Driver::from_parts(bin, sym).unwrap()
    }

    fn one_note_module(expansion: Expansion) -> Module {
        let mut pat = Pattern::new(16);
        pat.rows[0][0].push(Event::Note(40));
        Module {
            songs: vec![Song {
                title: "t".into(),
                frames_per_row: 6.0,
                rows_per_pattern: 16,
                patterns: vec![pat],
                order: vec![0],
                loop_pos: 0,
                instruments: vec![Instrument { duty: None, envelope: None }],
                samples: Vec::new(),
            }],
            album: String::new(),
            artist: String::new(),
            copyright: String::new(),
            expansion,
        }
    }

    #[test]
    fn the_header_cannot_claim_a_chip_the_driver_does_not_drive() {
        // Before this, an `expansion=vrc6` song against a 2A03 driver emitted
        // a warning and set the header bit anyway — a file claiming a chip
        // that nothing in it ever writes to, which no downstream check could
        // detect because the header was the only claim.
        let err = emit(&one_note_module(Expansion::Vrc6), &stub_driver(0)).unwrap_err().to_string();
        assert!(err.contains("nothing writes to"), "{}", err);
        assert!(err.contains("expansion=none"), "and says how to fix it: {}", err);

        // A driver that declares VRC6 may carry the flag.
        let ok = emit(&one_note_module(Expansion::Vrc6), &stub_driver(0x01)).unwrap();
        assert_eq!(ok.nsf[0x7B], 0x01);

        // And the byte comes from the driver, so a VRC6-capable driver still
        // flags the file even when the song asks for nothing: its init code
        // touches those registers, and a player must map the chip to see them.
        let plain = emit(&one_note_module(Expansion::None), &stub_driver(0x01)).unwrap();
        assert_eq!(plain.nsf[0x7B], 0x01);

        // The ordinary case is unchanged.
        let strict = emit(&one_note_module(Expansion::None), &stub_driver(0)).unwrap();
        assert_eq!(strict.nsf[0x7B], 0x00);
    }

}
