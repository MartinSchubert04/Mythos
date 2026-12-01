//! Probar la sincronización de subtítulos (`mythos_media::subsync`) con archivos reales.
//!
//! ```text
//! cargo run --release -p mythos-media --example subsync -- <video o audio> <sub.srt> [opciones]
//!   --ref <sub.srt>     referencia = las líneas de un subtítulo en sync (en vez del audio)
//!   --truth <sub.srt>   el mismo subtítulo en sync: mide cuántas líneas quedan bien (< 0,3 s)
//!   --shift <s>         correr el subtítulo (prueba)
//!   --speed <r>         multiplicar sus tiempos (prueba; p. ej. 0.959 = de 25 a 23,976 fps)
//!   --cut <a:b:s>       desde el segundo `a` del subtítulo correrlo `s` más (repetible: escenas
//!                       que el subtítulo no tiene); con `b` > 0 se borran las líneas entre a y b
//!   --only <a:b>        referencia solo entre esos segundos (lo que estaría bajado)
//!   --channel <fc|mix>  canal del audio (fc = el central, donde va el diálogo en 5.1)
//! ```
use mythos_media::subsync::{self, SpeechMap, FRAME_S};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Instant;

fn parse_srt(path: &str) -> Vec<(f64, f64)> {
    let raw = std::fs::read(path).expect("srt");
    let text: String = raw.iter().map(|&b| b as char).collect();
    let ts = |s: &str| -> Option<f64> {
        let s = s.trim().replace(',', ".");
        let mut t = 0.0;
        for p in s.split(':') {
            t = t * 60.0 + p.trim().parse::<f64>().ok()?;
        }
        Some(t)
    };
    text.lines()
        .filter_map(|l| {
            let (a, b) = l.split_once("-->")?;
            Some((ts(a)?, ts(b.split_whitespace().next()?)?))
        })
        .collect()
}

fn speech(path: &str, channel: &str) -> (SpeechMap, f64) {
    // Cache al lado del archivo (decodificar una película entera tarda).
    let cache = format!("{path}.{channel}.vad");
    if let Ok(probs) = std::fs::read(&cache) {
        let dur = probs.len() as f64 * FRAME_S;
        let mut m = SpeechMap::new(dur);
        m.fill(0.0, &probs);
        return (m, dur);
    }
    let t0 = Instant::now();
    let af = if channel == "fc" { "pan=mono|c0=FC" } else { "aresample=16000" };
    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i", path, "-vn", "-sn", "-map", "0:a:0", "-af", af, "-ac", "1", "-ar", "16000", "-f", "s16le", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("ffmpeg");
    let mut bytes = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut bytes).unwrap();
    child.wait().unwrap();
    let pcm: Vec<i16> = bytes.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
    let dur = pcm.len() as f64 / 16000.0;
    let dec = t0.elapsed();
    let mut det = earshot::Detector::default();
    let probs = subsync::detect_speech(&mut det, &pcm);
    eprintln!("audio {dur:.0} s: decode {:.1} s, vad {:.1} s", dec.as_secs_f64(), (t0.elapsed() - dec).as_secs_f64());
    let _ = std::fs::write(&cache, &probs);
    let mut m = SpeechMap::new(dur);
    m.fill(0.0, &probs);
    (m, dur)
}

/// `--sweep`: con la referencia completa se sacan los tiempos "verdaderos" del subtítulo; después,
/// con solo una ventana de referencia (lo que estaría bajado) y el subtítulo corrido al azar, se
/// cuenta cuántas veces confía y, cuando confía, cuántas líneas de la ventana quedan bien.
fn sweep(full: &SpeechMap, cues: &[(f64, f64)]) {
    let base = subsync::align(full, cues);
    let truth: Vec<f64> = cues.iter().enumerate().map(|(i, c)| c.0 * base.ratio + base.offset_of(i)).collect();
    let dur = full.frames.len() as f64 * FRAME_S;
    let mut seed = 12345u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 100_000) as f64 / 100_000.0
    };
    for win in [120.0, 180.0, 300.0, 600.0, 1200.0] {
        let (mut runs, mut conf, mut wrong) = (0, 0, 0);
        let mut start = 0.0;
        while start + win < dur - 600.0 {
            let shift = (rnd() - 0.5) * 60.0;
            let sub: Vec<(f64, f64)> = cues.iter().map(|&(a, b)| (a + shift, b + shift)).collect();
            let mut m = full.clone();
            for (i, f) in m.frames.iter_mut().enumerate() {
                let t = i as f64 * FRAME_S;
                if t < start || t >= start + win {
                    *f = subsync::UNKNOWN;
                }
            }
            let al = subsync::align(&m, &sub);
            runs += 1;
            if al.confident {
                conf += 1;
                let inside: Vec<usize> = (0..cues.len()).filter(|&i| truth[i] >= start && truth[i] < start + win).collect();
                let ok = inside.iter().filter(|&&i| (sub[i].0 * al.ratio + al.offset_of(i) - truth[i]).abs() < 0.3).count();
                if (ok as f64) < inside.len() as f64 * 0.8 {
                    wrong += 1;
                    println!("  WRONG win {win} at {start:.0}: {ok}/{} ok, score {:.1} null {:.1}, ratio {:.5}, segs {:?}", inside.len(), al.score, al.null_score, al.ratio, al.segments.iter().map(|s| (s.first, s.offset_s - shift)).collect::<Vec<_>>());
                }
            }
            start += 700.0;
        }
        println!("window {win:>5} s: {runs} runs, confident {conf}, wrong when confident {wrong}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (media, sub) = (&args[0], &args[1]);
    let opt = |k: &str| args.iter().position(|a| a == k).map(|i| args[i + 1].clone());
    let all = |k: &str| args.iter().enumerate().filter(|(_, a)| *a == k).map(|(i, _)| args[i + 1].clone()).collect::<Vec<_>>();
    let mut cues = parse_srt(sub);
    let truth = cues.clone();
    let shift: f64 = opt("--shift").map_or(0.0, |s| s.parse().unwrap());
    let speed: f64 = opt("--speed").map_or(1.0, |s| s.parse().unwrap());
    let mut keep: Vec<bool> = vec![true; cues.len()];
    for c in all("--cut") {
        let p: Vec<f64> = c.split(':').map(|x| x.parse().unwrap()).collect();
        for (i, q) in cues.iter_mut().enumerate() {
            if q.0 >= p[0] && q.0 < p[1] {
                keep[i] = false;
            }
            if q.0 >= p[0] {
                *q = (q.0 + p[2], q.1 + p[2]);
            }
        }
    }
    let cues: Vec<(f64, f64)> = cues.iter().map(|&(a, b)| (a * speed + shift, b * speed + shift)).collect();
    let (cues, truth): (Vec<_>, Vec<_>) = cues.into_iter().zip(truth).zip(keep).filter(|(_, k)| *k).map(|(x, _)| x).unzip();

    let channel = opt("--channel").unwrap_or_else(|| "fc".into());
    let mut reference = match opt("--ref") {
        Some(r) => {
            let rc = parse_srt(&r);
            let end = rc.iter().map(|c| c.1).fold(0.0, f64::max) + 60.0;
            SpeechMap::from_cues(end, &rc)
        }
        None => speech(media, &channel).0,
    };
    // `--neg`: el subtítulo es de otra película; ninguna ventana tendría que dar confianza.
    if args.iter().any(|a| a == "--neg") {
        let dur = reference.frames.len() as f64 * FRAME_S;
        for win in [180.0, 600.0, 1800.0, dur] {
            let (mut runs, mut conf) = (0, 0);
            let mut start = 0.0;
            while start + win <= dur {
                let mut m = reference.clone();
                for (i, f) in m.frames.iter_mut().enumerate() {
                    let t = i as f64 * FRAME_S;
                    if t < start || t >= start + win {
                        *f = subsync::UNKNOWN;
                    }
                }
                let al = subsync::align(&m, &cues);
                runs += 1;
                if al.confident {
                    conf += 1;
                    println!("  CONFIDENT win {win:.0} at {start:.0}: score {:.1} null {:.1} segs {}", al.score, al.null_score, al.segments.len());
                }
                start += win.max(1500.0);
            }
            println!("negative window {win:>6.0} s: {runs} runs, confident {conf}");
        }
        return;
    }
    if args.iter().any(|a| a == "--sweep") {
        sweep(&reference, &cues);
        return;
    }
    if let Some(o) = opt("--only") {
        let p: Vec<f64> = o.split(':').map(|x| x.parse().unwrap()).collect();
        for (i, f) in reference.frames.iter_mut().enumerate() {
            let t = i as f64 * FRAME_S;
            if t < p[0] || t >= p[1] {
                *f = subsync::UNKNOWN;
            }
        }
    }
    let t0 = Instant::now();
    let al = subsync::align(&reference, &cues);
    println!(
        "align {:.2} s | cues {} | known {:.0} s | ratio {:.5} | score {:.1} null {:.1} base {:.1} | confident {}",
        t0.elapsed().as_secs_f64(),
        cues.len(),
        al.known_s,
        al.ratio,
        al.score,
        al.null_score,
        al.base_score,
        al.confident
    );
    let clock = |t: f64| format!("{}{:02}:{:02}:{:04.1}", if t < 0.0 { "-" } else { "" }, (t.abs() / 3600.0) as u32, (t.abs() / 60.0) as u32 % 60, t.abs() % 60.0);
    for s in &al.segments {
        let a = cues[s.first].0 * al.ratio + s.offset_s;
        let b = cues[s.last].1 * al.ratio + s.offset_s;
        println!("  lines {:>4}..{:<4} video {} → {}  offset {:+.3} s", s.first, s.last, clock(a), clock(b), s.offset_s);
    }
    if opt("--truth").is_some() || shift != 0.0 || speed != 1.0 || !all("--cut").is_empty() {
        let ok = cues.iter().enumerate().filter(|(i, c)| (c.0 * al.ratio + al.offset_of(*i) - truth[*i].0).abs() < 0.3).count();
        let in_ref = cues.iter().enumerate().filter(|(i, _)| reference.known_at(truth[*i].0)).count();
        println!("  good: {ok}/{} lines (of them {in_ref} inside the known reference)", cues.len());
    }
}
