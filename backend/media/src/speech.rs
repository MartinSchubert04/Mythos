//! Sincronización automática de subtítulos externos: la parte con E/S (`POST /{session}/subs/sync`).
//! El algoritmo está en `subsync`.
//!
//! Referencia, en orden:
//! 1. Un subtítulo interno de texto ya extraído entero (`subs`): sus líneas están en sync.
//! 2. La voz del audio. Un trabajo por sesión la va sacando de a tramos de `CHUNK_S` con ffmpeg
//!    (solo el canal central en 5.1/7.1, donde va el diálogo; 16 kHz mono) y el detector `earshot`:
//!    - Solo de lo ya bajado (lector pasivo, sin pedir piezas) y alrededor de donde se está mirando
//!      (`AROUND_S` para cada lado, lo más cerca primero, adelante antes que atrás).
//!    - Un ffmpeg a la vez en todo el server, un hilo, prioridad mínima, y nunca mientras la
//!      sesión arranca o busca colchón (como las miniaturas).
//!    - Para un torrent queda en disco (`subs/{hash}_{archivo}_a{pista}.speech`, un byte cada
//!      16 ms: ~900 KB una película de 4 h): volver a verla ya tiene la voz. Se borra con el torrent.
//!    - Se detiene solo si nadie pidió sincronizar en `IDLE_STOP`.
//!
//! El pedido nunca espera a ffmpeg: alinea con lo que haya y la UI vuelve a pedir más tarde (si
//! todavía no hay confianza, o para seguir los cortes que vengan más adelante).

use crate::engine::Engine;
use crate::session::PlaySession;
use crate::stream::{json_error, Role};
use crate::subsync::{self, SpeechMap, FRAME_S, UNKNOWN};
use crate::MediaState;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::Semaphore;

/// Tramo de audio (segundos): la unidad de "ya se sabe".
const CHUNK_S: f64 = 60.0;
/// Como mucho tantos tramos seguidos por ffmpeg.
const MAX_RUN: usize = 10;
/// Hasta dónde mirar alrededor de la posición (para cada lado).
const AROUND_S: f64 = 2400.0;
/// ffmpeg sin escribir nada este tiempo: está esperando piezas que no están (se corta).
const STALL: Duration = Duration::from_secs(15);
/// Sin pedidos de sincronizar este tiempo, el trabajo se detiene.
const IDLE_STOP: Duration = Duration::from_secs(600);
/// Tope de líneas de un pedido.
const MAX_CUES: usize = 20_000;

/// Un ffmpeg de voz a la vez en todo el server, y como mucho dos alineaciones (CPU) a la vez.
fn ffmpeg_slot() -> &'static Semaphore {
    static S: OnceLock<Semaphore> = OnceLock::new();
    S.get_or_init(|| Semaphore::new(1))
}
fn align_slot() -> &'static Semaphore {
    static S: OnceLock<Semaphore> = OnceLock::new();
    S.get_or_init(|| Semaphore::new(2))
}

struct Job {
    /// Índice (de ffprobe) de la pista de audio.
    audio: usize,
    /// Solo el canal central (5.1 o más). Si ffmpeg se queja, se pasa a mezclar todo.
    center: AtomicBool,
    duration: f64,
    map: Mutex<SpeechMap>,
    focus: Mutex<f64>,
    last_req: Mutex<Instant>,
    running: AtomicBool,
    /// Tramos que ffmpeg no pudo leer (no se reintentan en esta sesión).
    failed: Mutex<HashSet<usize>>,
    cache: Option<PathBuf>,
}

#[derive(Default)]
pub struct SpeechState {
    job: Mutex<Option<Arc<Job>>>,
    /// El último resultado y de qué salió (líneas + referencia): la UI vuelve a pedir cada tanto y,
    /// si no apareció voz nueva, no se repite la cuenta (unos segundos de CPU en una película larga).
    last: Mutex<Option<(u64, subsync::Alignment)>>,
}

#[derive(Deserialize)]
pub struct SyncRequest {
    /// Inicio y fin (segundos del subtítulo) de cada línea, en el orden de la UI.
    pub cues: Vec<(f64, f64)>,
    /// Posición actual de la reproducción (segundos del archivo).
    #[serde(default)]
    pub at: f64,
    /// Pista de audio elegida (índice de `audio_tracks`); si no, la primera.
    #[serde(default)]
    pub audio: Option<usize>,
}

#[derive(Serialize)]
struct SyncResponse {
    /// "subtitle" (un interno) o "audio".
    source: &'static str,
    #[serde(flatten)]
    alignment: subsync::Alignment,
    /// Segundos de la película (alrededor de `at`) cuya voz todavía falta sacar de lo ya bajado.
    pending_s: f64,
}

/// Duración, pistas de audio (índice, canales) y subtítulos internos de texto de la sesión.
fn media_facts(s: &PlaySession) -> Option<(f64, Vec<(usize, u32)>)> {
    let duration = s.info.lock().unwrap().as_ref().and_then(|i| i.duration_s).filter(|d| *d > 1.0)?;
    let audio = s.probe.lock().unwrap().as_ref().map(|p| p.audio.iter().map(|a| (a.track.index, a.channels)).collect()).unwrap_or_default();
    Some((duration, audio))
}

pub async fn sync(e: &Arc<Engine>, s: Arc<PlaySession>, mut req: SyncRequest) -> Response {
    s.touch();
    if req.cues.is_empty() || req.cues.len() > MAX_CUES || req.cues.iter().any(|(a, b)| !a.is_finite() || !b.is_finite() || *a < -3600.0 || *a > 86_400.0) {
        return json_error(StatusCode::BAD_REQUEST, "invalid cues");
    }
    // Subtítulos viejos traen alguna línea con el fin antes del inicio: queda de duración cero
    // (no suma ni resta) en vez de rechazar todo el pedido.
    for c in &mut req.cues {
        c.1 = c.1.max(c.0);
    }
    let Some((duration, audio)) = media_facts(&s) else {
        return json_error(StatusCode::CONFLICT, "duration not known yet");
    };
    let at = if req.at.is_finite() { req.at.clamp(0.0, duration) } else { 0.0 };

    // 1. Un subtítulo interno de texto completo.
    let (reference, source, pending_s) = match crate::subs::reference_cues(e, &s, req.cues.len()).await {
        Some(c) => (SpeechMap::from_cues(duration, &c), "subtitle", 0.0),
        None => {
            // 2. La voz del audio.
            let Some(&(track, channels)) = audio.iter().find(|(i, _)| Some(*i) == req.audio).or(audio.first()) else {
                return json_error(StatusCode::CONFLICT, "no audio track");
            };
            let job = job_for(e, &s, track, channels, duration);
            *job.focus.lock().unwrap() = at;
            *job.last_req.lock().unwrap() = Instant::now();
            if !job.running.swap(true, Ordering::SeqCst) {
                tokio::spawn(run(e.clone(), s.clone(), job.clone()));
            }
            let pending = pending_chunks(e, &s, &job).len() as f64 * CHUNK_S;
            let map = job.map.lock().unwrap().clone();
            (map, "audio", pending)
        }
    };
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        source.hash(&mut h);
        reference.frames.hash(&mut h);
        for (a, b) in &req.cues {
            (a.to_bits(), b.to_bits()).hash(&mut h);
        }
        h.finish()
    };
    let cached = s.speech.last.lock().unwrap().as_ref().filter(|(k, _)| *k == key).map(|(_, a)| a.clone());
    let alignment = match cached {
        Some(a) => a,
        None => {
            let _slot = align_slot().acquire().await;
            let cues = req.cues;
            match tokio::task::spawn_blocking(move || subsync::align(&reference, &cues)).await {
                Ok(a) => {
                    *s.speech.last.lock().unwrap() = Some((key, a.clone()));
                    a
                }
                Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("alignment failed: {err}")),
            }
        }
    };
    tracing::debug!(session = %s.id, source, known = alignment.known_s, score = alignment.score, null = alignment.null_score, confident = alignment.confident, segments = alignment.segments.len(), "subtitle sync");
    let mut r = axum::Json(SyncResponse { source, alignment, pending_s }).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn job_for(e: &Engine, s: &PlaySession, audio: usize, channels: u32, duration: f64) -> Arc<Job> {
    let mut slot = s.speech.job.lock().unwrap();
    if let Some(j) = slot.as_ref().filter(|j| j.audio == audio) {
        return j.clone();
    }
    let cache = s.torrent().map(|t| e.subs_dir.join(format!("{}_{}_a{audio}.speech", t.hash, t.idx)));
    let mut map = SpeechMap::new(duration);
    if let Some(saved) = cache.as_ref().and_then(|p| std::fs::read(p).ok()).filter(|b| b.len() == map.frames.len()) {
        map.frames = saved;
    }
    let j = Arc::new(Job {
        audio,
        center: AtomicBool::new(channels >= 6),
        duration,
        map: Mutex::new(map),
        focus: Mutex::new(0.0),
        last_req: Mutex::new(Instant::now()),
        running: AtomicBool::new(false),
        failed: Mutex::new(HashSet::new()),
        cache,
    });
    *slot = Some(j.clone());
    j
}

fn chunk_count(duration: f64) -> usize {
    (duration / CHUNK_S).ceil() as usize
}

/// ¿Falta la voz de ese tramo? (Se da por sabido con el 90 % de sus cuadros.)
fn chunk_todo(map: &SpeechMap, c: usize) -> bool {
    let per = (CHUNK_S / FRAME_S).round() as usize;
    let (a, b) = ((c * per).min(map.frames.len()), ((c + 1) * per).min(map.frames.len()));
    b > a && map.frames[a..b].iter().filter(|f| **f == UNKNOWN).count() * 10 > b - a
}

/// ¿Está bajado lo del archivo que corresponde a esos segundos? (Estimado con el bitrate medio,
/// con margen; un link directo se lee siempre.)
fn on_disk(e: &Engine, s: &PlaySession, from_s: f64, to_s: f64, duration: f64, haves: Option<&Vec<bool>>) -> bool {
    let Some(t) = s.torrent() else { return true };
    let Some(h) = haves else { return false };
    let len = t.geom.len;
    let byte = |x: f64| ((x / duration).clamp(0.0, 1.0) * len as f64) as u64;
    let (a, b) = (byte(from_s - 10.0), byte(to_s + 10.0).min(len.saturating_sub(1)));
    let _ = e;
    (t.geom.piece_at(a)..=t.geom.piece_at(b)).all(|p| h.get(p).copied().unwrap_or(false))
}

/// Los tramos que faltan y ya se pueden leer, del más cercano a la posición al más lejano.
fn pending_chunks(e: &Engine, s: &PlaySession, j: &Job) -> Vec<usize> {
    let n = chunk_count(j.duration);
    let focus = (*j.focus.lock().unwrap() / CHUNK_S) as usize;
    let around = (AROUND_S / CHUNK_S) as usize;
    let haves = s.torrent().and_then(|t| crate::window::haves(&e.api, t.handle.info_hash()));
    let map = j.map.lock().unwrap();
    let failed = j.failed.lock().unwrap();
    let mut out = Vec::new();
    for d in 0..=around {
        for c in [focus.checked_add(d), if d > 0 { focus.checked_sub(d) } else { None }].into_iter().flatten() {
            if c < n && !failed.contains(&c) && chunk_todo(&map, c) && on_disk(e, s, c as f64 * CHUNK_S, (c + 1) as f64 * CHUNK_S, j.duration, haves.as_ref()) {
                out.push(c);
            }
        }
    }
    out
}

/// Se puede trabajar: la sesión reproduce y no le falta colchón (las miniaturas usan lo mismo).
fn calm(s: &PlaySession) -> bool {
    s.state() == MediaState::Ready && !s.starving()
}

async fn run(e: Arc<Engine>, s: Arc<PlaySession>, j: Arc<Job>) {
    let mut since_save = 0usize;
    // Tramo que se quedó esperando piezas y cuántas veces seguidas (la estimación por bitrate
    // puede fallar donde el bitrate no es parejo): a la tercera se deja para otra sesión.
    let mut stalls = (usize::MAX, 0u32);
    loop {
        if s.is_closed() || j.last_req.lock().unwrap().elapsed() > IDLE_STOP {
            break;
        }
        if !calm(&s) {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        let todo = pending_chunks(&e, &s, &j);
        let Some(&first) = todo.first() else {
            // Nada bajado sin leer cerca: a esperar que avance la descarga (o la posición).
            tokio::time::sleep(Duration::from_secs(15)).await;
            continue;
        };
        // Tramos seguidos hacia adelante desde el primero (un solo ffmpeg).
        let set: HashSet<usize> = todo.iter().copied().collect();
        let mut count = 1;
        while count < MAX_RUN && set.contains(&(first + count)) {
            count += 1;
        }
        let permit = ffmpeg_slot().acquire().await;
        if s.is_closed() {
            break;
        }
        let res = extract(&e, &s, &j, first, count).await;
        drop(permit);
        match res {
            Ok(done) => {
                since_save += done;
                if done == 0 {
                    // Se quedó esperando piezas (la estimación falló): otra vuelta en un rato.
                    stalls = if stalls.0 == first { (first, stalls.1 + 1) } else { (first, 1) };
                    if stalls.1 >= 3 {
                        j.failed.lock().unwrap().insert(first);
                    }
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
            }
            Err(err) => {
                tracing::debug!(session = %s.id, "speech extraction failed at {}s: {err:#}", first as f64 * CHUNK_S);
                if j.center.swap(false, Ordering::SeqCst) {
                    continue; // sin canal central: se reintenta mezclando todo
                }
                j.failed.lock().unwrap().extend(first..first + count);
            }
        }
        if since_save >= 5 {
            save(&j).await;
            since_save = 0;
        }
    }
    save(&j).await;
    j.running.store(false, Ordering::SeqCst);
}

async fn save(j: &Job) {
    let Some(path) = j.cache.clone() else { return };
    let frames = j.map.lock().unwrap().frames.clone();
    if frames.iter().all(|f| *f == UNKNOWN) {
        return;
    }
    let tmp = path.with_extension("speech.tmp");
    if tokio::fs::write(&tmp, &frames).await.is_ok() {
        let _ = tokio::fs::rename(&tmp, &path).await;
    }
}

/// Saca la voz de `count` tramos desde el tramo `first`. Devuelve cuántos tramos completó.
async fn extract(e: &Engine, s: &PlaySession, j: &Job, first: usize, count: usize) -> anyhow::Result<usize> {
    let start = first as f64 * CHUNK_S;
    let len = (count as f64 * CHUNK_S).min(j.duration - start).max(1.0);
    let filter = if j.center.load(Ordering::SeqCst) { "pan=mono|c0=FC" } else { "aresample=16000" };
    let mut cmd = crate::util::tool_command(&e.cfg.ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-threads", "1", "-ss"])
        .arg(format!("{start:.3}"))
        .args(["-i", &e.internal_url(&s.id, Role::Passive), "-t"])
        .arg(format!("{len:.3}"))
        .args(["-map", &format!("0:{}", j.audio), "-vn", "-sn", "-dn", "-af", filter, "-ac", "1", "-ar", "16000", "-f", "s16le", "pipe:1"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    crate::thumbs::lowest_priority(&mut cmd);
    let mut child = cmd.spawn()?;
    let mut out = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout"))?;
    let mut det = earshot::Detector::default();
    let frame_bytes = earshot::FRAME_SIZE * 2;
    let mut pending: Vec<u8> = Vec::with_capacity(1 << 16);
    let mut buf = vec![0u8; 1 << 16];
    let mut frames_done = 0usize;
    let mut stalled = false;
    loop {
        match tokio::time::timeout(STALL, out.read(&mut buf)).await {
            Err(_) => {
                stalled = true;
                break;
            }
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                pending.extend_from_slice(&buf[..n]);
                let whole = pending.len() / frame_bytes * frame_bytes;
                if whole > 0 {
                    let pcm: Vec<i16> = pending[..whole].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
                    pending.drain(..whole);
                    let probs = subsync::detect_speech(&mut det, &pcm);
                    j.map.lock().unwrap().fill(start + frames_done as f64 * FRAME_S, &probs);
                    frames_done += probs.len();
                }
            }
            Ok(Err(err)) => return Err(err.into()),
        }
        if s.is_closed() {
            stalled = true;
            break;
        }
    }
    if stalled {
        let _ = child.start_kill();
    }
    let status = child.wait_with_output().await?;
    if !stalled && !status.status.success() && frames_done == 0 {
        anyhow::bail!("ffmpeg: {}", String::from_utf8_lossy(&status.stderr).trim());
    }
    let done_s = frames_done as f64 * FRAME_S;
    // Llegó al final del pedido (o del archivo): los tramos de ese tramo quedan sabidos aunque al
    // final del archivo sobren cuadros sin audio.
    if !stalled && done_s + 1.0 >= len {
        return Ok(count);
    }
    Ok((done_s / CHUNK_S) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_todo_threshold() {
        let mut m = SpeechMap::new(180.0);
        assert!(chunk_todo(&m, 0));
        m.fill(0.0, &vec![100u8; (CHUNK_S / FRAME_S) as usize]);
        assert!(!chunk_todo(&m, 0));
        assert!(chunk_todo(&m, 1));
        assert!(!chunk_todo(&m, 3), "beyond the end is never pending");
    }
}
