//! Headless subcommands: `check`, `compile`, `render`, `info`.
//!
//! ```text
//! viper check   song.vip
//! viper compile song.vip --driver driver.bin [--sym driver.sym] -o song.nsf [--title T]
//! viper render  song.nsf [-o mix.wav] [--stems DIR] [--triggers drums.mid]
//!               [--log writes.txt] [--loops N | --frames N] [--song N]
//!               [--rate HZ] [--bpm B]
//! viper info    song.nsf
//! viper rip     song.nsf [--trace out.tsv]
//! viper gen     --style DIR --seed N [-o songs/] [--count N] [--key K] [--bpm B]
//! ```

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

use crate::{compile, vip};

const USAGE: &str = "\
viper — vim-keybound chiptune tracker + NSF compiler

usage:
  viper [song.vip]                          open the tracker
  viper check song.vip                      parse and report problems
  viper compile song.vip [more.vip ...] --driver BIN [--sym SYM] -o out.nsf [--title T]
                [--nsfe out.nsfe]
      several .vip files become one multi-song NSF (album bundle); an .nsfe
      output (by extension or --nsfe) carries per-track titles and times
  viper fmt song.vip [-o out.vip] [--stop-vibrato]
                                            rewrite in canonical form; optionally
                                            end each vibrato with V00
  viper render song.nsf [-o mix.wav] [--stems DIR] [--triggers drums.mid]
                        [--log writes.txt] [--loops N] [--frames N]
                        [--vip song.vip] [--song N] [--rate HZ] [--bpm B]
                        [--tail SEC]
      --vip takes the exact intro/loop length from the source; without it
      the loop is detected from the driver's RAM state, which can overshoot
      by up to one pass.
  viper info song.nsf
  viper dpcm encode in.wav -o out.dmc [--rate 15] [--gain 1.0] [--level 64]
                   [--mode trellis|greedy] [--hp 20] [--trim -60|off] [--max-bytes 4081]
  viper dpcm decode in.dmc -o out.wav [--rate 15] [--level 64]   # through the DMC model
  viper dpcm info a.dmc [b.dmc ...] [--rate 15]                  # sizes, levels, drift, budget
  viper dpcm synth kick|snare|hat|tom -o out.wav [--rate 15]     # built-in recipes as WAV
  viper import [song.mid] --map map.vmap [-o song.vip]            # MIDI → .vip (see docs/FORMAT.md)
  viper verify song.nsf|writes.log --against other.log [--vip song.vip]
                [--loops N | --frames N] [--song N] [-o normalized.log]
      diff viper's register-write log against another emulator's dump
      (NSFPlay, Mesen, FCEUX Lua — any `frame addr value` shape); exits 1
      on the first PLAY frame that differs. -o writes the other log in
      viper's canonical form.
  viper rip song.nsf|game.nes|writes.log [-o out.vip] [--bpm B] [--song N]
                [--frames N] [--press start@120] [--trace out.tsv]
      read music back out of a compiled NSF, out of a game cartridge by
      playing it, or out of any `frame addr value` register dump another
      emulator produced; without -o it only reports what it found.
      --bpm skips tempo detection; --press works a title screen.
  viper gen --style DIR [--seed N] [--count N] [-o DIR|FILE] [--key E] [--bpm 200]
            [--scale NAME] [--motif on|off] [--form N] [--driver BIN --sym SYM]
            [--artist NAME] [--prefix NAME]
      one song per seed (seed..seed+count-1) written as .vip; prints a
      one-line report per song
";

struct Args {
    positional: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(args: &[String]) -> Self {
        let mut positional = Vec::new();
        let mut flags = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if let Some(name) = a.strip_prefix("--") {
                let takes_value = !matches!(name, "help" | "stems-only" | "stop-vibrato");
                if takes_value && i + 1 < args.len() && !args[i + 1].starts_with("--") {
                    flags.push((name.to_string(), Some(args[i + 1].clone())));
                    i += 2;
                    continue;
                }
                flags.push((name.to_string(), None));
            } else if a == "-o" {
                flags.push(("out".to_string(), args.get(i + 1).cloned()));
                i += 2;
                continue;
            } else {
                positional.push(a.clone());
            }
            i += 1;
        }
        Self { positional, flags }
    }
    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }
    fn get(&self, name: &str) -> Option<&str> {
        self.flags.iter().rev().find(|(n, _)| n == name).and_then(|(_, v)| v.as_deref())
    }
    fn num<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>> {
        self.get(name).map(|v| v.parse::<T>().map_err(|_| anyhow!("--{} expects a number, got {:?}", name, v))).transpose()
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let cmd = args[0].as_str();
    let a = Args::parse(&args[1..]);
    match cmd {
        // Anything the dispatcher does not know is treated as a filename to
        // open in the tracker, so a missing arm here is not an error message
        // but an editor full of a file called `--version`.
        "--version" | "-V" | "version" => {
            println!("viper {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "check" => check(&a),
        "dpcm" => dpcm_cmd(&a),
        "import" => import_cmd(&a),
        "gen" => gen(&a),
        "fmt" => fmt(&a),
        "compile" => compile_cmd(&a),
        "render" => render(&a),
        "info" => info(&a),
        "verify" => verify(&a),
        "rip" => rip(&a),
        _ => {
            print!("{}", USAGE);
            Ok(())
        }
    }
}

fn load_song(path: &Path) -> Result<(crate::Song, Vec<String>)> {
    vip::load(path)
}

fn check(a: &Args) -> Result<()> {
    let path = a.positional.first().map(PathBuf::from).context("check: need a .vip path")?;
    let (song, warnings) = load_song(&path)?;
    for w in &warnings {
        println!("warning: {}", w);
    }
    let lowered = compile::lower(&song, path.parent())?;
    for w in &lowered.warnings {
        println!("warning: {}", w);
    }
    let s = &lowered.module.songs[0];
    println!(
        "{}: {} phrases, order {} entries, {} BPM ({:.2} frames/row){}, {} frames ≈ {:.1}s",
        path.display(),
        song.phrases.len(),
        s.order.len(),
        song.bpm,
        s.frames_per_row,
        if lowered.tempo_changes > 0 { format!(", tempo changes {}", lowered.tempo_changes) } else { String::new() },
        s.total_frames(),
        s.total_frames() as f64 / 60.0988
    );
    if warnings.is_empty() && lowered.warnings.is_empty() {
        println!("ok");
    }
    Ok(())
}

fn gen(a: &Args) -> Result<()> {
    let style_dir = a.get("style").map(PathBuf::from).context("gen: need --style DIR")?;
    let style = crate::style::Style::load(&style_dir)?;
    let seed0: u64 = a.num::<u64>("seed")?.unwrap_or(1);
    let count: u64 = a.num::<u64>("count")?.unwrap_or(1).max(1);
    let out = a.get("out").map(PathBuf::from);
    let prefix = a.get("prefix").unwrap_or("gen").to_string();
    let key = match a.get("key") {
        Some(k) => Some(crate::gen::parse_key(k).ok_or_else(|| anyhow!("bad --key {:?}", k))?),
        None => None,
    };
    let driver = a.get("driver").map(|bin| {
        let bin = PathBuf::from(bin);
        let sym = a.get("sym").map(PathBuf::from).unwrap_or_else(|| bin.with_extension("sym"));
        (bin, sym)
    });
    for i in 0..count {
        let seed = seed0 + i;
        let params = crate::style::GenParams {
            seed,
            key,
            bpm: a.num::<u16>("bpm")?,
            scale: a.get("scale").map(String::from),
            motif: match a.get("motif") { Some("on") => Some(true), Some("off") => Some(false), _ => None },
            form: a.num::<usize>("form")?,
            driver: driver.clone(),
            artist: a.get("artist").unwrap_or("").to_string(),
        };
        let (song, info) = crate::style::generate_with_info(&style, &params)?;
        let r = crate::style::report(&song);
        let text = vip::to_vip(&song);
        let header = gen_header_comment(&style.name, &style.version, seed, &song.key_name, &info, &r);
        let text = format!("{}{}", header, text);
        let path = match &out {
            Some(p) if p.is_dir() || count > 1 || p.extension().is_none() => {
                std::fs::create_dir_all(p)?;
                p.join(format!("{}_{:03}.vip", prefix, seed))
            }
            Some(p) => p.clone(),
            None => PathBuf::from(format!("{}_{:03}.vip", prefix, seed)),
        };
        std::fs::write(&path, &text).with_context(|| format!("write {}", path.display()))?;
        println!(
            "{}\t{}\tseed={}\tkey={} {}\tbpm={}\tbars={}\ttimbre={}\tmotif={}\tdensity={:.2}\trange={}",
            path.display(), song.title, seed, crate::vip::key_name(info.key), info.scale, song.bpm, r.bars, info.timbre, info.motif_name, r.lead_density, r.lead_range
        );
    }
    Ok(())
}

/// `viper import song.mid --map map.vmap -o song.vip`
fn import_cmd(a: &Args) -> Result<()> {
    let map_path = a.get("map").map(PathBuf::from).context("import: need --map map.vmap")?;
    let map = crate::import::parse_map(&std::fs::read_to_string(&map_path).with_context(|| format!("read {}", map_path.display()))?)
        .with_context(|| format!("parsing {}", map_path.display()))?;
    let midi_path = match a.positional.first() {
        Some(p) => PathBuf::from(p),
        None => {
            let s = map.source.clone().context("import: need a .mid path, or @source midi=... in the map")?;
            match map_path.parent() {
                Some(d) if s.is_relative() => d.join(s),
                _ => s,
            }
        }
    };
    let out = a.get("out").map(PathBuf::from).unwrap_or_else(|| midi_path.with_extension("vip"));
    let midi = crate::import::parse_midi(&std::fs::read(&midi_path).with_context(|| format!("read {}", midi_path.display()))?)
        .with_context(|| format!("{}", midi_path.display()))?;
    let (song, report) = crate::import::import(&midi, &map)?;
    let header = format!("# imported by viper import from {} with {}\n# {}\n", midi_path.display(), map_path.display(), report.summary().replace('\n', "\n# "));
    std::fs::write(&out, format!("{}{}", header, vip::to_vip(&song))).with_context(|| format!("write {}", out.display()))?;
    println!("{}", report.summary());
    println!("→ {}", out.display());
    Ok(())
}

/// `viper dpcm encode|decode|info|synth` — the sample workbench.
fn dpcm_cmd(a: &Args) -> Result<()> {
    use crate::dpcm;
    let sub = a.positional.first().map(String::as_str).unwrap_or("");
    let rate: u8 = a.num::<u8>("rate")?.unwrap_or(15);
    if rate > 15 {
        bail!("--rate must be 0..=15");
    }
    let level: u8 = a.num::<u8>("level")?.unwrap_or(64).min(127);
    match sub {
        "encode" => {
            let input = a.positional.get(1).map(PathBuf::from).context("dpcm encode: need an input .wav")?;
            let out = a.get("out").map(PathBuf::from).unwrap_or_else(|| input.with_extension("dmc"));
            let (src_hz, wave) = viper_apu::wav::read_wav(&std::fs::read(&input).with_context(|| format!("read {}", input.display()))?)
                .with_context(|| format!("{}", input.display()))?;
            let opts = dpcm::EncodeOptions {
                rate,
                gain: a.num::<f32>("gain")?.unwrap_or(1.0),
                level,
                mode: match a.get("mode") {
                    None | Some("trellis") => dpcm::Mode::Trellis,
                    Some("greedy") => dpcm::Mode::Greedy,
                    Some(m) => bail!("--mode {}: want trellis or greedy", m),
                },
                hp_hz: a.num::<f32>("hp")?.unwrap_or(20.0),
                trim_db: match a.get("trim") {
                    Some("off") => None,
                    Some(v) => Some(v.parse::<f32>().map_err(|_| anyhow!("--trim wants dB or off"))?),
                    None => Some(-60.0),
                },
                max_bytes: a.num::<usize>("max-bytes")?.unwrap_or(4081),
            };
            let e = dpcm::encode(&wave, src_hz as f32, &opts)?;
            std::fs::write(&out, &e.data).with_context(|| format!("write {}", out.display()))?;
            let s = &e.stats;
            println!(
                "{} → {}: {} bytes ({:.0}% of 4081), {:.1} ms @ rate {} ({:.0} Hz), levels {}..{}, {} clamped, SNR trellis {:.1} dB / greedy {:.1} dB",
                input.display(), out.display(), s.bytes, s.bytes as f32 * 100.0 / 4081.0, s.seconds * 1000.0, rate,
                dpcm::rate_hz(rate), s.min_level, s.max_level, s.clamps, s.snr_db, s.snr_greedy_db
            );
            Ok(())
        }
        "decode" => {
            let input = a.positional.get(1).map(PathBuf::from).context("dpcm decode: need an input .dmc")?;
            let out = a.get("out").map(PathBuf::from).unwrap_or_else(|| input.with_extension("wav"));
            let data = std::fs::read(&input).with_context(|| format!("read {}", input.display()))?;
            let wave = dpcm::decode_wave(&data, rate, level);
            let f = std::fs::File::create(&out).with_context(|| format!("create {}", out.display()))?;
            viper_apu::wav::write_wav(std::io::BufWriter::new(f), dpcm::rate_hz(rate).round() as u32, &wave)?;
            println!("{} → {}: {} samples at {:.0} Hz", input.display(), out.display(), wave.len(), dpcm::rate_hz(rate));
            Ok(())
        }
        "info" => {
            if a.positional.len() < 2 {
                bail!("dpcm info: need one or more .dmc files");
            }
            let mut total_aligned = 0usize;
            for p in &a.positional[1..] {
                let data = std::fs::read(p).with_context(|| format!("read {}", p))?;
                let levels = viper_apu::apu::decode_dmc(&data, rate, level);
                let (lo, hi) = (levels.iter().copied().min().unwrap_or(level), levels.iter().copied().max().unwrap_or(level));
                let end = levels.last().copied().unwrap_or(level);
                let mean: f32 = levels.iter().map(|&l| l as f32).sum::<f32>() / levels.len().max(1) as f32;
                let ok = data.len() % 16 == 1 && data.len() <= 4081;
                total_aligned += (data.len() + 63) & !63;
                println!(
                    "{:<40} {:>5} bytes {} {:6.1} ms  levels {:>3}..{:<3} start {} → end {} (drift {:+})  DC {:+.1}",
                    p, data.len(), if ok { "ok  " } else { "BAD " }, data.len() as f32 * 8.0 / dpcm::rate_hz(rate) * 1000.0,
                    lo, hi, level, end, end as i32 - level as i32, mean - level as f32
                );
            }
            println!("total {} bytes 64-byte aligned = {:.1}% of the 16 KB DPCM window", total_aligned, total_aligned as f32 * 100.0 / 16384.0);
            Ok(())
        }
        "synth" => {
            let name = a.positional.get(1).map(String::as_str).context("dpcm synth: need kick|snare|hat|tom")?;
            let hz = dpcm::rate_hz(rate);
            let wave = dpcm::synth(name, hz).ok_or_else(|| anyhow!("unknown recipe {:?} (have {})", name, dpcm::SYNTH_NAMES.join(", ")))?;
            let out = a.get("out").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(format!("{}.wav", name)));
            let f = std::fs::File::create(&out).with_context(|| format!("create {}", out.display()))?;
            viper_apu::wav::write_wav(std::io::BufWriter::new(f), hz.round() as u32, &wave)?;
            println!("{} → {} ({:.0} ms at {:.0} Hz)", name, out.display(), wave.len() as f32 / hz * 1000.0, hz);
            Ok(())
        }
        _ => bail!("usage: viper dpcm encode|decode|info|synth ... (see viper --help)"),
    }
}

fn fmt(a: &Args) -> Result<()> {
    let path = a.positional.first().map(PathBuf::from).context("fmt: need a .vip path")?;
    let out = a.get("out").map(PathBuf::from).unwrap_or_else(|| path.clone());
    let (mut song, warnings) = load_song(&path)?;
    for w in &warnings {
        eprintln!("warning: {}", w);
    }
    if a.flag("stop-vibrato") {
        println!("vibrato  {} V00 written", song.stop_vibrato());
    }
    std::fs::write(&out, vip::to_vip(&song)).with_context(|| format!("write {}", out.display()))?;
    println!("{} → {}", path.display(), out.display());
    Ok(())
}

fn compile_cmd(a: &Args) -> Result<()> {
    if a.positional.is_empty() {
        bail!("compile: need at least one .vip path");
    }
    let paths: Vec<PathBuf> = a.positional.iter().map(PathBuf::from).collect();
    let out = a.get("out").map(PathBuf::from).unwrap_or_else(|| paths[0].with_extension("nsf"));
    let mut driver: Option<viper_nsf::Driver> = match a.get("driver") {
        Some(bin) => {
            let bin = PathBuf::from(bin);
            let sym = a.get("sym").map(PathBuf::from).unwrap_or_else(|| bin.with_extension("sym"));
            Some(viper_nsf::Driver::load(&bin, &sym)?)
        }
        None => None,
    };
    let mut songs = Vec::new();
    for path in &paths {
        let (mut song, warnings) = load_song(path)?;
        for w in &warnings {
            eprintln!("warning: {}: {}", path.display(), w);
        }
        if song.title.is_empty() {
            song.title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        }
        if driver.is_none() {
            driver = Some(
                compile::load_song_driver(&song, path.parent())
                    .context("compile: pass --driver BIN or add an @driver directive to the song")?,
            );
        }
        songs.push((song, path.clone()));
    }
    let build = |pack: usize, warn: bool| -> Result<(viper_nsf::Module, u32)> {
        let mut module: Option<viper_nsf::Module> = None;
        let mut total_frames = 0u32;
        for (song, path) in &songs {
            let lowered = compile::lower_with(song, path.parent(), pack)?;
            if warn {
                for w in &lowered.warnings {
                    eprintln!("warning: {}: {}", path.display(), w);
                }
                if lowered.tempo_changes > 0 {
                    println!("tempo    {}: {} changes", path.display(), lowered.tempo_changes);
                }
            }
            total_frames += lowered.module.songs[0].total_frames();
            match module.as_mut() {
                None => module = Some(lowered.module),
                Some(m) => m.songs.extend(lowered.module.songs),
            }
        }
        let mut module = module.unwrap();
        if let Some(t) = a.get("title") {
            if module.songs.len() == 1 {
                module.songs[0].title = t.to_string();
            } else {
                module.album = t.to_string();
            }
        }
        Ok((module, total_frames))
    };
    let driver = driver.unwrap();
    let (mut module, total_frames) = build(1, true)?;
    let mut emitted = viper_nsf::emit(&module, &driver)?;
    // Only a single song goes into a cartridge bank of its own; a
    // multi-song NSF (an album volume) may use the whole 32 KB image.
    if emitted.spilled && songs.len() == 1 {
        // Past $C000 the image is still a valid NSF but no cartridge bank
        // can hold it. Packing phrases into longer patterns trades order
        // list bytes for stream sharing, so try each run length and keep
        // the smallest.
        let unpacked = emitted.data_bytes;
        let mut best_k = 1;
        for k in [2usize, 3, 4, 6] {
            // A packing that does not fit at all is just one that does not help.
            let Ok((packed, _)) = build(k, false) else { continue };
            let Ok(again) = viper_nsf::emit(&packed, &driver) else { continue };
            if again.data_bytes < emitted.data_bytes {
                best_k = k;
                module = packed;
                emitted = again;
            }
        }
        if best_k > 1 {
            println!("packed   {} phrases a pattern: song data {} → {} bytes{}", best_k, unpacked, emitted.data_bytes, if emitted.spilled { " (still past $C000)" } else { "" });
        } else {
            println!("song data {} bytes runs past $C000; no pattern packing helps", unpacked);
        }
    }
    for w in &emitted.warnings {
        eprintln!("warning: {}", w);
    }
    let is_nsfe = out.extension().is_some_and(|e| e.eq_ignore_ascii_case("nsfe"));
    let bytes = if is_nsfe { &emitted.nsfe } else { &emitted.nsf };
    std::fs::write(&out, bytes).with_context(|| format!("write {}", out.display()))?;
    if let Some(extra) = a.get("nsfe") {
        std::fs::write(extra, &emitted.nsfe).with_context(|| format!("write {}", extra))?;
        println!("nsfe     → {}", extra);
    }
    println!(
        "{}",
        compile_summary_line(module.songs.len(), &out.display().to_string(), bytes.len(), emitted.data_bytes, emitted.sample_bytes, total_frames)
    );
    Ok(())
}

fn info(a: &Args) -> Result<()> {
    let path = a.positional.first().map(PathBuf::from).context("info: need an .nsf path")?;
    let nsf = viper_apu::Nsf::parse(&std::fs::read(&path)?)?;
    println!("{}", path.display());
    println!("  title      {}", nsf.name);
    println!("  artist     {}", nsf.artist);
    println!("  copyright  {}", nsf.copyright);
    println!("  songs      {} (start {})", nsf.songs, nsf.start_song);
    println!("  load/init/play  ${:04X} / ${:04X} / ${:04X}", nsf.load, nsf.init, nsf.play);
    println!("  data       {} bytes{}", nsf.data.len(), if nsf.bankswitched() { " (bankswitched)" } else { "" });
    println!("  region     {}  expansion ${:02X}", if nsf.pal { "PAL" } else { "NTSC" }, nsf.expansion);
    for (i, t) in nsf.track_names.iter().enumerate() {
        let ms = nsf.track_times.get(i).copied().unwrap_or(0);
        println!("  {:>2}. {:<28} {}:{:02}", i + 1, t, ms / 60000, (ms / 1000) % 60);
    }
    Ok(())
}

/// Stage 24: `viper verify song.nsf --against other.log`. Our log comes
/// from rendering the NSF (same `--vip` / `--frames` / `--loops` rules as
/// `render`) or, when the positional is not an NSF, from a saved log.
fn verify(a: &Args) -> Result<()> {
    let path = a.positional.first().map(PathBuf::from).context("verify: need an .nsf or a viper .log")?;
    let against = a.get("against").map(PathBuf::from).context("verify: need --against other.log")?;
    let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let ours: Vec<viper_apu::RegWrite> = if bytes.starts_with(b"NESM\x1A") || bytes.starts_with(b"NSFE") {
        let nsf = viper_apu::Nsf::parse(&bytes)?;
        let mut opts = viper_apu::RenderOptions {
            song: a.num::<u8>("song")?.unwrap_or(0),
            loops: a.num::<u32>("loops")?.unwrap_or(1),
            tail_seconds: a.num::<f64>("tail")?.unwrap_or(0.0),
            ..Default::default()
        };
        let mut fixed_frames = a.num::<u32>("frames")?;
        if let Some(vp) = a.get("vip") {
            let vp = PathBuf::from(vp);
            let (song, _) = load_song(&vp)?;
            let lowered = compile::lower(&song, vp.parent())?;
            let (intro, looped) = lowered.module.songs[0].intro_and_loop_frames();
            fixed_frames = Some(intro + looped * opts.loops.max(1) + (opts.tail_seconds * 60.0988) as u32);
        }
        let r = match fixed_frames {
            Some(frames) => {
                opts.max_seconds = frames as f64 / 60.0988;
                viper_apu::render::render_frames(&nsf, &opts, frames)?
            }
            None => viper_apu::render(&nsf, &opts)?,
        };
        println!("viper: {} frames, {} writes", r.total_frames, r.log.len());
        r.log
    } else {
        let log = viper_apu::verify::parse_log(&String::from_utf8_lossy(&bytes));
        println!("viper log {}: {} writes", path.display(), log.len());
        log
    };
    let other_text = std::fs::read_to_string(&against).with_context(|| format!("read {}", against.display()))?;
    let theirs = viper_apu::verify::parse_log(&other_text);
    if theirs.is_empty() {
        bail!("verify: no register writes recognised in {}", against.display());
    }
    println!("other log {}: {} writes", against.display(), theirs.len());
    if let Some(out) = a.get("out") {
        std::fs::write(out, viper_apu::verify::format_log(&theirs)).with_context(|| format!("write {}", out))?;
        println!("normalized → {}", out);
    }
    let report = viper_apu::verify::compare(&ours, &theirs);
    print!("{}", report.summary());
    if report.ok() {
        println!("ok");
        Ok(())
    } else {
        std::process::exit(1);
    }
}

fn render(a: &Args) -> Result<()> {
    let path = a.positional.first().map(PathBuf::from).context("render: need an .nsf path")?;
    let nsf = viper_apu::Nsf::parse(&std::fs::read(&path).with_context(|| format!("read {}", path.display()))?)?;
    let stems_dir = a.get("stems").map(PathBuf::from);
    let out = a.get("out").map(PathBuf::from);
    let triggers = a.get("triggers").map(PathBuf::from);
    let log = a.get("log").map(PathBuf::from);
    if out.is_none() && stems_dir.is_none() && triggers.is_none() && log.is_none() {
        bail!("render: nothing to do — pass -o, --stems, --triggers, or --log");
    }
    let mut opts = viper_apu::RenderOptions {
        song: a.num::<u8>("song")?.unwrap_or(0),
        sample_rate: a.num::<u32>("rate")?.unwrap_or(44_100),
        loops: a.num::<u32>("loops")?.unwrap_or(1),
        tail_seconds: a.num::<f64>("tail")?.unwrap_or(1.0),
        stems: stems_dir.is_some(),
        ..Default::default()
    };
    let mut fixed_frames = a.num::<u32>("frames")?;
    let mut bpm_from_vip: Option<f64> = None;
    // DPCM stem names: from the song's sample list when --vip is given,
    // otherwise the built-in bank order.
    let mut sample_names: Vec<String> = crate::dpcm::default_bank().iter().map(|s| s.name.to_string()).collect();
    if let Some(vp) = a.get("vip") {
        let vp = PathBuf::from(vp);
        let (song, _) = load_song(&vp)?;
        let lowered = compile::lower(&song, vp.parent())?;
        let s = &lowered.module.songs[0];
        sample_names = s.samples.iter().map(|x| x.name.clone()).collect();
        let (intro, looped) = s.intro_and_loop_frames();
        let tail = (opts.tail_seconds * 60.0988) as u32;
        fixed_frames = Some(intro + looped * opts.loops.max(1) + tail);
        // The tail is silence after the last loop, not the song starting over.
        opts.cut_frame = Some(intro + looped * opts.loops.max(1));
        bpm_from_vip = Some(song.bpm as f64);
        println!("from {}: intro {} frames, loop {} frames × {}", vp.display(), intro, looped, opts.loops.max(1));
    }
    if let Some(frames) = fixed_frames {
        opts.max_seconds = frames as f64 / 60.0988;
    }
    let r = if let Some(frames) = fixed_frames {
        viper_apu::render::render_frames(&nsf, &opts, frames)?
    } else {
        viper_apu::render(&nsf, &opts)?
    };
    let secs = r.total_frames as f64 / 60.0988;
    match r.loop_frames {
        Some(l) => println!("loop: {} frames ({:.2}s); rendered {} frames ({:.1}s)", l, l as f64 / 60.0988, r.total_frames, secs),
        None => println!("rendered {} frames ({:.1}s){}", r.total_frames, secs, if fixed_frames.is_none() { " — no loop detected" } else { "" }),
    }
    if let Some(p) = &out {
        let f = std::fs::File::create(p).with_context(|| format!("create {}", p.display()))?;
        viper_apu::wav::write_wav(std::io::BufWriter::new(f), r.sample_rate, &r.mix)?;
        println!("mix      → {}", p.display());
    }
    if let Some(dir) = &stems_dir {
        std::fs::create_dir_all(dir)?;
        // Name DPCM stems after the sample that produced them. Stems are
        // indexed by order of first use in the register log; the NSF's
        // sample table order (= .vip order) is recovered from the $4012
        // value, which increases with table position for viper output.
        let mut used = r.dpcm_samples.clone();
        used.sort_unstable();
        for s in &r.stems {
            let name = match s.name.strip_prefix("dpcm").and_then(|n| n.parse::<usize>().ok()) {
                Some(i) if i < r.dpcm_samples.len() => {
                    let table_pos = used.iter().position(|&a| a == r.dpcm_samples[i]).unwrap_or(i);
                    sample_names.get(table_pos).cloned().unwrap_or_else(|| s.name.clone())
                }
                _ => s.name.clone(),
            };
            let p = dir.join(format!("{}.wav", name));
            let f = std::fs::File::create(&p).with_context(|| format!("create {}", p.display()))?;
            viper_apu::wav::write_wav(std::io::BufWriter::new(f), r.sample_rate, &s.samples)?;
            println!("stem     → {}", p.display());
        }
    }
    if let Some(p) = &triggers {
        let bpm = a.num::<f64>("bpm")?.or(bpm_from_vip).unwrap_or(120.0);
        let mut hits = Vec::new();
        for t in &r.triggers {
            let time_s = (t.frame.saturating_sub(1)) as f64 / 60.0988 + t.cycle as f64 / viper_apu::host::CPU_HZ;
            let note = match t.kind {
                viper_apu::TriggerKind::Dpcm { addr_reg } => {
                    let idx = r.dpcm_samples.iter().position(|&x| x == addr_reg).unwrap_or(0);
                    [36u8, 38, 42, 46, 49, 45][idx.min(5)]
                }
                viper_apu::TriggerKind::Noise => 42,
            };
            hits.push(viper_apu::midi::DrumHit { time_s, note, velocity: 100 });
        }
        let f = std::fs::File::create(p).with_context(|| format!("create {}", p.display()))?;
        viper_apu::midi::write_drum_midi(std::io::BufWriter::new(f), bpm, &hits)?;
        println!("triggers → {} ({} hits @ {} BPM)", p.display(), hits.len(), bpm);
    }
    if let Some(p) = &log {
        std::fs::write(p, viper_apu::render::format_log(&r.log))?;
        println!("log      → {} ({} writes)", p.display(), r.log.len());
    }
    Ok(())
}

/// `viper rip` — read music back out of a compiled NSF, or out of any
/// register dump another emulator produced.
fn rip(a: &Args) -> Result<()> {
    let path = a.positional.first().map(PathBuf::from).context("rip: need an .nsf or a register log")?;
    let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let song_idx = a.num::<u8>("song")?.unwrap_or(0);
    let frames = a.num::<u32>("frames")?;

    // Three ways in, all ending at the same register log. An NSF is run by
    // the player; a cartridge is booted and listened to; a dump from another
    // emulator is simply read. Nothing downstream knows the difference,
    // which is the point — there is one transcriber, not three.
    let (trace, loop_frames, source) = if bytes.starts_with(b"NESM\x1A") || bytes.starts_with(b"NSFE") {
        let nsf = viper_apu::Nsf::parse(&bytes)?;
        let (t, looped) = viper_apu::trace::trace_nsf(&nsf, song_idx, frames)?;
        (t, looped, format!("{} song {}", path.display(), song_idx))
    } else if bytes.starts_with(b"NES\x1A") {
        // Ten seconds by default: long enough for a title theme to state
        // itself, short enough to be worth waiting for.
        let n = frames.unwrap_or(600);
        let presses = parse_presses(a.get("press"))?;
        let (_, log) = viper_apu::nes::run(&bytes, n, &presses)?;
        if log.is_empty() {
            bail!(
                "rip: {} wrote nothing to the sound chip in {} frames. Games do not \
                 play until something asks them to — try --press start@120, or a \
                 longer --frames.",
                path.display(),
                n
            );
        }
        let t = viper_apu::trace(&log);
        (t, None, format!("{} (played for {} frames)", path.display(), n))
    } else {
        let log = viper_apu::verify::parse_log(&String::from_utf8_lossy(&bytes));
        if log.is_empty() {
            bail!("rip: no register writes recognised in {}", path.display());
        }
        let mut t = viper_apu::trace(&log);
        if let Some(n) = frames {
            t.truncate(n as usize);
        }
        (t, None, format!("{} (register log)", path.display()))
    };
    if trace.is_empty() {
        bail!("rip: nothing to transcribe in {}", path.display());
    }

    if let Some(out) = a.get("trace") {
        std::fs::write(out, viper_apu::trace::format_trace(&trace)).with_context(|| format!("write {}", out))?;
        println!("trace → {}", out);
    }

    // A tempo out of range produces a .vip that parses and then refuses to
    // compile — `frames per row exceeds 255` — long after the rip reported
    // success. Detection cannot reach these values; only a user can.
    let bpm = a.num::<u16>("bpm")?;
    if let Some(b) = bpm {
        if !(4..=900).contains(&b) {
            bail!("--bpm {} is out of range; a row must last between 1 and 255 frames, so 4..=900", b);
        }
    }
    let opts = crate::rip::RipOptions { bpm };
    let (mut song, mut report, _grid) = crate::rip::rip(&trace, &opts)?;
    report.source = source;
    report.loop_frames = loop_frames;
    song.title = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();

    if let Some(out) = a.get("out") {
        let text = vip::to_vip(&song);
        std::fs::write(out, provenance(&report, &path) + &text).with_context(|| format!("write {}", out))?;
        println!("→ {}", out);
    }
    print!("{}", report.summary());
    if a.get("out").is_none() {
        println!("(no -o given, so nothing was written)");
    }
    Ok(())
}

/// Parse `--press start@120,a@240` into a schedule of button presses.
///
/// A game sits on its title screen until something asks it to start, so
/// without this a capture only ever hears the title theme.
fn parse_presses(spec: Option<&str>) -> Result<Vec<viper_apu::nes::Press>> {
    let Some(spec) = spec else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for part in spec.split(',').filter(|p| !p.is_empty()) {
        let (name, at) = part.split_once('@').unwrap_or((part, "60"));
        let buttons = viper_apu::nes::button(name).ok_or_else(|| {
            anyhow!("--press: '{}' is not a button (a, b, select, start, up, down, left, right)", name)
        })?;
        let frame: u32 = at
            .parse()
            .map_err(|_| anyhow!("--press: '{}' is not a frame number", at))?;
        // Eight frames is a comfortable press: long enough that a game
        // polling once a frame cannot miss it, short enough not to read as
        // holding the button down.
        out.push(viper_apu::nes::Press { frame, buttons, hold: 8 });
    }
    Ok(out)
}

/// A header comment saying where the file came from and what was inferred.
/// A ripped song looks exactly like a hand-written one, and six months later
/// nobody remembers which is which.
fn provenance(r: &crate::rip::Report, src: &Path) -> String {
    format!(
        "# ripped by viper from {}\n\
         # {} frames, {} BPM ({:?} — see the rip report)\n\
         # Inferred, not read: tempo, phrase boundaries, instruments. The\n\
         # original instrument identities and any groove are not recoverable.\n\n",
        src.display(),
        r.frames,
        r.bpm,
        r.fit.unwrap_or(crate::rip::Fit::Told),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Args {
        Args::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_flag_whose_value_looks_like_a_flag_is_silently_dropped() {
        // `viper rip x.nsf --frames --song 0` runs the whole song rather
        // than one frame, and says nothing. Pinned because it is surprising,
        // not because it is right: whoever changes this should have to come
        // here and delete a test that explains what the old behaviour was.
        let a = parse(&["x.nsf", "--frames", "--song", "0"]);
        assert_eq!(a.get("frames"), None, "--frames swallowed nothing and vanished");
        assert_eq!(a.get("song"), Some("0"));
        assert_eq!(a.positional, vec!["x.nsf"]);
    }

    #[test]
    fn an_unlisted_boolean_flag_swallows_the_next_argument() {
        // `takes_value` is a hardcoded exception list. A flag on it behaves;
        // one that is not eats whatever follows, including the input file.
        // This is the test that fails the day someone adds a boolean flag
        // and forgets to add it to the list.
        let listed = parse(&["--stems-only", "a.nsf"]);
        assert_eq!(listed.positional, vec!["a.nsf"], "a listed flag leaves the file alone");

        let unlisted = parse(&["--stems", "a.nsf"]);
        assert_eq!(unlisted.get("stems"), Some("a.nsf"), "and an unlisted one eats it");
        assert!(unlisted.positional.is_empty());
    }

    #[test]
    fn a_negative_number_is_a_value_not_a_flag() {
        // `viper dpcm encode --trim -60` has to work; only `--` starts a
        // flag, so a leading minus is fine.
        assert_eq!(parse(&["--trim", "-60"]).get("trim"), Some("-60"));
    }

    #[test]
    fn a_trailing_output_flag_yields_no_path_rather_than_an_error() {
        let a = parse(&["compile", "song.vip", "-o"]);
        assert_eq!(a.get("out"), None, "the output path is quietly absent");
        assert_eq!(a.positional, vec!["compile", "song.vip"]);
        // And `-o` takes whatever follows, flag-looking or not.
        assert_eq!(parse(&["-o", "--stems"]).get("out"), Some("--stems"));
    }

    #[test]
    fn a_repeated_flag_keeps_the_last_one() {
        // `.rev().find()` — an undocumented contract that scripts building
        // command lines by appending depend on.
        assert_eq!(parse(&["--song", "1", "--song", "2"]).get("song"), Some("2"));
    }

    /// Parse a compile summary the way the downstream packer does: find the
    /// byte counts inside the parentheses. Deliberately a separate
    /// implementation rather than a call back into `cli`, because the point
    /// is to fail when the *shape* changes, not when the format string moves.
    fn scrape_compile_sizes(line: &str) -> Option<(usize, usize)> {
        let data = line.split(" song data").next()?.rsplit('(').next()?.trim().parse().ok()?;
        let samples = line.split(" samples)").next()?.rsplit(", ").next()?.trim().parse().ok()?;
        Some((data, samples))
    }

    #[test]
    fn the_compile_summary_still_yields_the_numbers_a_packer_needs() {
        // The downstream album build runs a throwaway compile of every song
        // purely to read these two counts back out of stdout, then bin-packs
        // tracks into 32 KB volumes. There is no --json, so this line is the
        // interface. Rewording "song data" to "data" breaks that build, and
        // this test is where that becomes visible.
        let line = compile_summary_line(1, "/tmp/out.nsf", 17601, 699, 1089, 196);
        assert_eq!(scrape_compile_sizes(&line), Some((699, 1089)));
        assert!(line.contains("17601 bytes"), "the total is there too: {}", line);
        assert!(line.contains("196 frames"), "{}", line);
        assert!(line.contains("3.3s"), "and a duration to one decimal: {}", line);
    }

    #[test]
    fn the_gen_header_marker_is_matched_verbatim_downstream() {
        // Curation scripts find generated songs by this exact prefix. It is
        // a marker rather than prose — including the em dash, which is the
        // character most likely to be "tidied" into a hyphen by someone
        // normalising punctuation, and doing so makes every song invisible
        // to the tools that pick them.
        assert_eq!(GEN_HEADER_MARKER, "# generated by viper gen — style ");
        assert!(GEN_HEADER_MARKER.contains('\u{2014}'), "an em dash, not a hyphen");
    }

    #[test]
    fn a_press_schedule_reads_like_one() {
        let p = parse_presses(Some("start@120,a@240")).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].frame, p[0].buttons), (120, viper_apu::nes::BTN_START));
        assert_eq!((p[1].frame, p[1].buttons), (240, viper_apu::nes::BTN_A));
        assert!(p[0].hold > 1, "held long enough that a game polling once a frame sees it");
        // A bare button means "soon", since that is what you want most of
        // the time and remembering a frame number is the fiddly part.
        assert_eq!(parse_presses(Some("start")).unwrap()[0].buttons, viper_apu::nes::BTN_START);
        assert!(parse_presses(None).unwrap().is_empty());
        // And a typo is named rather than silently ignored, because a
        // capture that hears nothing is otherwise very hard to explain.
        let err = parse_presses(Some("turbo@10")).unwrap_err().to_string();
        assert!(err.contains("turbo") && err.contains("not a button"), "{}", err);
        assert!(parse_presses(Some("start@soon")).unwrap_err().to_string().contains("frame number"));
    }

    #[test]
    fn a_numeric_flag_says_which_flag_was_wrong() {
        let a = parse(&["--song", "x"]);
        let err = a.num::<u32>("song").unwrap_err().to_string();
        assert!(err.contains("--song") && err.contains("number"), "{}", err);
        // Absent is not an error; it is a default the caller chooses.
        assert!(a.num::<u32>("frames").unwrap().is_none());
    }
}

// ---------- the output other programs read ----------
//
// viper prints for people, but a handful of those lines are also parsed by
// scripts — the downstream album build reads a song's compiled size out of
// the compile summary, and picks generated songs by the header comment
// `viper gen` leaves in each file. Neither is a documented interface and
// there is no `--json`, so the wording *is* the contract.
//
// They live here, named, rather than inline in the middle of a function, so
// that the contract has somewhere to be tested and so that changing it is a
// visible act rather than a passing edit. The tests below say which
// consumers depend on what. That list is incomplete by construction: it
// covers what someone wrote down, not every script in the world.

/// The marker every `viper gen` header comment starts with. Scripts find
/// generated songs by matching this exact prefix, em dash included.
pub const GEN_HEADER_MARKER: &str = "# generated by viper gen — style ";

/// The two comment lines `viper gen` writes at the top of each song.
pub fn gen_header_comment(
    style_name: &str,
    style_version: &str,
    seed: u64,
    key_name: &str,
    info: &crate::style::GenInfo,
    r: &crate::style::Report,
) -> String {
    format!(
        "{}{} v{} seed {} key {} progression {} form {} motif {} shape {} timbre {}\n\
         # {} bars, {} unique phrases, lead density {:.2}, lead range {} semitones, {} drum hits\n",
        GEN_HEADER_MARKER,
        style_name,
        style_version,
        seed,
        key_name,
        info.progression,
        info.form,
        if info.motif { "on" } else { "off" },
        info.motif_name,
        info.timbre,
        r.bars,
        r.unique_phrases,
        r.lead_density,
        r.lead_range,
        r.drum_hits
    )
}

/// The line `viper compile` prints when it has written a file. The two byte
/// counts inside the parentheses are what a packer needs to decide how many
/// songs fit in one 32 KB image.
pub fn compile_summary_line(songs: usize, out: &str, total: usize, data: usize, samples: usize, frames: u32) -> String {
    format!(
        "{} song(s) → {}: {} bytes ({} song data, {} samples), {} frames ≈ {:.1}s",
        songs,
        out,
        total,
        data,
        samples,
        frames,
        frames as f64 / 60.0988
    )
}
