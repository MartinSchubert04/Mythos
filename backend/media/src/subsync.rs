//! Sincronización automática de subtítulos externos: el algoritmo (sin E/S).
//!
//! La referencia es *dónde se habla* en el archivo: la voz del audio (detector `earshot`, un cuadro
//! cada 16 ms) o, si el archivo trae un subtítulo de texto, sus líneas (ya están en sync). Cada línea
//! del subtítulo a sincronizar elige un desfase; seguir con el de la línea anterior es gratis y
//! cambiarlo cuesta `SPLIT_PENALTY`. Así un subtítulo corrido un tiempo fijo sale con un solo tramo,
//! y uno de la versión de cine sobre la extendida (escenas agregadas en el medio) o uno de "CD2"
//! (empieza en 0 pero es la segunda mitad) salen con un tramo por pedazo. Es lo mismo que hace
//! `alass`: programación dinámica sobre (línea, desfase), O(líneas × desfases).
//!
//! - Desfases en una grilla gruesa (`COARSE`, 0,4 s) en todo el rango posible (desde un cuarto de la
//!   duración antes hasta la duración entera después) y después cada tramo se afina de a un cuadro.
//! - Velocidad: además de 1, las relaciones de fps típicas (23.976 / 24 / 25). Gana la de más puntaje.
//! - La referencia se centra (se le resta la proporción media de voz): poner líneas donde hay voz
//!   suma, donde no hay resta, y donde no se sabe (lo que todavía no se bajó) no cuenta.
//! - Confianza: el mismo subtítulo invertido en el tiempo (mismas duraciones y huecos, pero sin
//!   relación con la película) se alinea igual; si el puntaje real no lo supera con margen, el
//!   resultado no se usa. Así una referencia corta (recién empezada la película) o un subtítulo de
//!   otra versión que no encaja en ningún lado no mueven nada.

/// Duración de un cuadro del detector de voz (256 muestras a 16 kHz).
pub const FRAME_S: f64 = 0.016;
/// Paso de la grilla gruesa de desfases (25 cuadros = 0,4 s).
const COARSE: i64 = 25;
/// Para elegir la velocidad alcanza una grilla 4 veces más gruesa (la DP cuesta 4 veces menos);
/// la ganadora se repite con `COARSE`.
const SCREEN: i64 = COARSE * 4;
/// Afinado de cada tramo: ± tantos cuadros alrededor del desfase grueso.
const FINE_RADIUS: i64 = 30;
/// Costo de cambiar de desfase entre una línea y la siguiente, en segundos de "voz bien cubierta".
pub const SPLIT_PENALTY: f64 = 4.0;
/// El puntaje real tiene que superar al del subtítulo invertido por este factor.
pub const MIN_GAIN: f64 = 2.0;
/// Y la voz cubierta tiene que llegar a tantos segundos (con poca referencia no se decide).
pub const MIN_SCORE: f64 = 8.0;
/// Una velocidad distinta de 1 tiene que superar a la de 1 por esta fracción (más dos cortes).
const RATIO_MARGIN: f64 = 0.15;
/// Valor de un cuadro sin dato.
pub const UNKNOWN: u8 = 255;

/// Relaciones de velocidad que se prueban (video / subtítulo).
pub const RATIOS: [f64; 7] = [
    1.0,
    25.0 / (24000.0 / 1001.0),
    (24000.0 / 1001.0) / 25.0,
    24.0 / (24000.0 / 1001.0),
    (24000.0 / 1001.0) / 24.0,
    25.0 / 24.0,
    24.0 / 25.0,
];

/// Dónde se habla: un valor por cuadro de `FRAME_S` (0..=250 = probabilidad de voz × 250,
/// `UNKNOWN` = todavía no se sabe).
#[derive(Clone, Debug)]
pub struct SpeechMap {
    pub frames: Vec<u8>,
}

impl SpeechMap {
    pub fn new(duration_s: f64) -> Self {
        Self { frames: vec![UNKNOWN; (duration_s / FRAME_S).ceil().max(1.0) as usize] }
    }

    /// Pone las probabilidades `probs` (una por cuadro) desde el segundo `start_s`.
    pub fn fill(&mut self, start_s: f64, probs: &[u8]) {
        let at = (start_s / FRAME_S).round().max(0.0) as usize;
        for (i, p) in probs.iter().enumerate() {
            if let Some(f) = self.frames.get_mut(at + i) {
                *f = (*p).min(250);
            }
        }
    }

    /// Las líneas de un subtítulo que ya está en sync (uno interno): voz donde hay línea. Solo se
    /// sabe entre la primera y la última.
    pub fn from_cues(duration_s: f64, cues: &[(f64, f64)]) -> Self {
        let mut m = Self::new(duration_s);
        let (Some(first), Some(last)) = (cues.iter().map(|c| c.0).reduce(f64::min), cues.iter().map(|c| c.1).reduce(f64::max)) else {
            return m;
        };
        let n = m.frames.len();
        let idx = |t: f64| ((t / FRAME_S).round().max(0.0) as usize).min(n);
        m.frames[idx(first)..idx(last)].fill(0);
        for &(a, b) in cues {
            m.frames[idx(a)..idx(b).max(idx(a))].fill(250);
        }
        m
    }

    /// Segundos con dato.
    pub fn known_s(&self) -> f64 {
        self.frames.iter().filter(|f| **f != UNKNOWN).count() as f64 * FRAME_S
    }

    /// ¿Ya se sabe el cuadro del segundo `t`?
    pub fn known_at(&self, t: f64) -> bool {
        self.frames.get((t / FRAME_S) as usize).is_some_and(|f| *f != UNKNOWN)
    }
}

/// Probabilidad de voz por cuadro (0..=250) de audio mono a 16 kHz.
pub fn detect_speech(det: &mut earshot::Detector, pcm: &[i16]) -> Vec<u8> {
    pcm.as_chunks::<{ earshot::FRAME_SIZE }>().0.iter().map(|f| (det.predict(*f).as_f32() * 250.0).round().clamp(0.0, 250.0) as u8).collect()
}

/// Un tramo del resultado: las líneas `first..=last` (índices del pedido) van `offset_s` segundos
/// más tarde (después de multiplicar por `ratio`).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Segment {
    pub first: usize,
    pub last: usize,
    pub offset_s: f64,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Alignment {
    /// Tiempo en el video = tiempo en el subtítulo × `ratio` + desfase del tramo.
    pub ratio: f64,
    pub segments: Vec<Segment>,
    /// Puntaje (segundos de voz bien cubierta, neto) del resultado y del subtítulo invertido.
    pub score: f64,
    pub null_score: f64,
    /// Puntaje sin mover nada (ratio 1, desfase 0).
    pub base_score: f64,
    /// Segundos de referencia con dato.
    pub known_s: f64,
    /// El resultado es confiable (ver el comentario del módulo).
    pub confident: bool,
}

impl Alignment {
    /// Desfase de la línea `i`.
    pub fn offset_of(&self, i: usize) -> f64 {
        self.segments.iter().find(|s| s.first <= i && i <= s.last).map_or(0.0, |s| s.offset_s)
    }
}

/// La voz se mide contra su entorno: ± tantos cuadros (15 s).
const LOCAL: usize = 940;

/// Suma acumulada de la referencia centrada, en segundos. Centrada *localmente*: a cada cuadro se
/// le resta la media de voz de los ±15 s alrededor. Con la media de todo el archivo, una canción
/// en los créditos (voz "continua" para el detector) se llevaba las últimas líneas; así una zona
/// pareja (toda voz o todo ruido) no atrae nada y lo que cuenta es dónde *empieza y termina* la
/// voz. Sin dato = 0. Fuera del archivo cuenta como silencio (antes, las líneas que no encajaban
/// se tiraban antes del segundo 0, donde no restaban).
struct Prefix {
    p: Vec<f64>,
    /// Pendiente fuera del archivo (por cuadro).
    outside: f64,
}

impl Prefix {
    fn new(m: &SpeechMap) -> Self {
        let n = m.frames.len();
        // Sumas acumuladas de voz y de cuadros con dato, para la media local.
        let (mut sv, mut sk) = (vec![0f64; n + 1], vec![0u32; n + 1]);
        for (i, f) in m.frames.iter().enumerate() {
            let known = *f != UNKNOWN;
            sv[i + 1] = sv[i] + if known { *f as f64 / 250.0 } else { 0.0 };
            sk[i + 1] = sk[i] + known as u32;
        }
        let total = if sk[n] > 0 { sv[n] / sk[n] as f64 } else { 0.0 };
        let mut p = Vec::with_capacity(n + 1);
        let mut acc = 0.0;
        p.push(0.0);
        for (i, f) in m.frames.iter().enumerate() {
            if *f != UNKNOWN {
                let (a, b) = (i.saturating_sub(LOCAL), (i + LOCAL + 1).min(n));
                let mean = (sv[b] - sv[a]) / (sk[b] - sk[a]).max(1) as f64;
                acc += (*f as f64 / 250.0 - mean) * FRAME_S;
            }
            p.push(acc);
        }
        Self { p, outside: -total.max(0.2) * FRAME_S }
    }

    #[inline(always)]
    fn at(&self, i: i64) -> f64 {
        let last = self.p.len() as i64 - 1;
        if i < 0 {
            // Así `span(a, b)` = (b − a) × `outside` (negativo) para un tramo antes del 0.
            i as f64 * self.outside
        } else if i > last {
            self.p[last as usize] + (i - last) as f64 * self.outside
        } else {
            self.p[i as usize]
        }
    }

    /// Puntaje de una línea [a, b) (en cuadros).
    #[inline(always)]
    fn span(&self, a: i64, b: i64) -> f64 {
        self.at(b) - self.at(a)
    }
}

/// Líneas en cuadros, ya multiplicadas por la relación de velocidad.
fn scaled(cues: &[(f64, f64)], ratio: f64) -> Vec<(i64, i64)> {
    cues.iter().map(|&(a, b)| (((a * ratio) / FRAME_S).round() as i64, ((b.max(a) * ratio) / FRAME_S).round() as i64)).collect()
}

/// Al cambiar de desfase, una línea puede quedar a lo sumo esto antes que la anterior (en cuadros).
const ORDER_SLACK: i64 = 60;

/// La programación dinámica sobre una grilla de desfases de `step` cuadros. Devuelve el mejor
/// puntaje y, con `keep`, el desfase (en cuadros) de cada línea.
///
/// Las líneas no se pueden desordenar: al cambiar de desfase, la línea no puede quedar antes que
/// la anterior. Sin esto, con la voz de un archivo entero, un tramo de "voz continua" (una canción
/// en los créditos) se llevaba cientos de líneas apiladas encima. Para la línea `i` con desfase
/// `o`, la anterior pudo tener cualquier desfase `≤ o + g` (`g` = el hueco entre las dos, en pasos
/// gruesos): el máximo de la fila anterior hasta ahí (máximo acumulado). Para reconstruir el
/// camino alcanza con guardar, por fila, dónde subió ese máximo acumulado (pocas posiciones).
fn dp(pre: &Prefix, cues: &[(i64, i64)], step: i64, keep: bool) -> (f64, Vec<i64>) {
    let (omin, n) = offset_range(pre.p.len() - 1, step);
    let penalty = SPLIT_PENALTY;
    let mut prev = vec![0f64; n];
    let mut cur = vec![0f64; n];
    let mut pmax = vec![0f64; n];
    let words = n.div_ceil(64);
    let mut jumps: Vec<u64> = if keep { vec![0; words * cues.len()] } else { Vec::new() };
    let mut records: Vec<Vec<u32>> = Vec::new();
    for (i, &(a, b)) in cues.iter().enumerate() {
        let gap = if i == 0 { 0 } else { ((a - cues[i - 1].0 + ORDER_SLACK) / step).max(0) as usize };
        if i > 0 {
            let mut m = f64::NEG_INFINITY;
            let mut rec = Vec::new();
            for o in 0..n {
                if prev[o] > m {
                    m = prev[o];
                    if keep {
                        rec.push(o as u32);
                    }
                }
                pmax[o] = m;
            }
            if keep {
                records.push(rec);
            }
        } else if keep {
            records.push(Vec::new());
        }
        let row = i * words;
        for o in 0..n {
            let d = (omin + o as i64) * step;
            let sc = pre.span(a + d, b + d);
            let stay = prev[o];
            let base = if i == 0 { f64::NEG_INFINITY } else { pmax[(o + gap).min(n - 1)] - penalty };
            cur[o] = if stay >= base {
                stay
            } else {
                if keep {
                    jumps[row + o / 64] |= 1 << (o % 64);
                }
                base
            } + sc;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let (arg, best) = prev.iter().enumerate().fold((0usize, f64::NEG_INFINITY), |acc, (o, v)| if *v > acc.1 { (o, *v) } else { acc });
    if !keep || cues.is_empty() {
        return (best, Vec::new());
    }
    let mut out = vec![0i64; cues.len()];
    let mut o = arg;
    for i in (0..cues.len()).rev() {
        out[i] = (omin + o as i64) * step;
        if jumps[i * words + o / 64] >> (o % 64) & 1 == 1 {
            let gap = ((cues[i].0 - cues[i - 1].0 + ORDER_SLACK) / step).max(0) as usize;
            let k = (o + gap).min(n - 1) as u32;
            let rec = &records[i];
            let p = rec.partition_point(|&x| x <= k);
            o = rec[p.saturating_sub(1)] as usize;
        }
    }
    (best, out)
}

/// Rango de desfases (en pasos de `step` cuadros) para un archivo de `frames` cuadros.
fn offset_range(frames: usize, step: i64) -> (i64, usize) {
    let total = frames as i64 / step;
    let omin = -(total / 4).max(1);
    let omax = total.max(1);
    (omin, (omax - omin + 1) as usize)
}

/// Puntaje de las líneas `seg` con un desfase fijo (en cuadros).
fn seg_score(pre: &Prefix, cues: &[(i64, i64)], d: i64) -> f64 {
    cues.iter().map(|&(a, b)| pre.span(a + d, b + d)).sum()
}

/// Alinea `cues` (inicio y fin en segundos del subtítulo, en cualquier orden) contra `reference`.
pub fn align(reference: &SpeechMap, cues: &[(f64, f64)]) -> Alignment {
    let pre = Prefix::new(reference);
    let known_s = reference.known_s();
    // Orden por inicio (la DP recorre las líneas en orden); los índices del resultado son los del pedido.
    let mut order: Vec<usize> = (0..cues.len()).collect();
    order.sort_by(|&x, &y| cues[x].0.total_cmp(&cues[y].0));
    let sorted: Vec<(f64, f64)> = order.iter().map(|&i| cues[i]).collect();
    let base_score = seg_score(&pre, &scaled(&sorted, 1.0), 0);
    let empty = Alignment { ratio: 1.0, segments: Vec::new(), score: 0.0, null_score: 0.0, base_score, known_s, confident: false };
    if sorted.is_empty() {
        return empty;
    }
    // La mejor velocidad (sin guardar el camino). Otra que 1 solo si gana con margen: con poca
    // referencia (unos minutos) 1,001 y un desfase apenas distinto encajan igual de bien ahí, pero
    // a las dos horas ya serían 7 s de error. Si de verdad es otra velocidad, con 1 hacen falta
    // muchos tramos y pierde por lejos.
    // En la grilla de `SCREEN` se preseleccionan hasta dos velocidades que le ganen a 1 (ahí 25/24
    // y 25/23,976 casi no se distinguen); la decisión se toma en la fina. Lo normal (velocidad 1)
    // cuesta una DP fina.
    let screen: Vec<(f64, f64)> = RATIOS.iter().map(|&r| (r, dp(&pre, &scaled(&sorted, r), SCREEN, false).0)).collect();
    let s1 = screen[0].1;
    let mut cands: Vec<(f64, f64)> = screen[1..].iter().copied().filter(|(_, s)| *s > s1 + s1.max(0.0) * RATIO_MARGIN / 2.0 + SPLIT_PENALTY).collect();
    cands.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut sc = scaled(&sorted, 1.0);
    let (score1, path1) = dp(&pre, &sc, COARSE, true);
    let need = score1.max(0.0) * RATIO_MARGIN + SPLIT_PENALTY * 2.0;
    let (mut ratio, mut score, mut coarse) = (1.0, score1, path1);
    for &(r, _) in cands.iter().take(2) {
        let x = scaled(&sorted, r);
        let (s, p) = dp(&pre, &x, COARSE, true);
        if s > score1 + need && s > score {
            (ratio, score, coarse, sc) = (r, s, p, x);
        }
    }

    // Modelo nulo: el mismo subtítulo al revés (mismas duraciones y huecos).
    let end = sorted.iter().map(|c| c.1).fold(0.0, f64::max);
    let mut mirrored: Vec<(f64, f64)> = sorted.iter().map(|&(a, b)| (end - b, end - a)).collect();
    mirrored.sort_by(|x, y| x.0.total_cmp(&y.0));
    let (null_score, _) = dp(&pre, &scaled(&mirrored, ratio), COARSE, false);

    // Tramos (corridas del mismo desfase grueso), afinados de a un cuadro.
    let mut segments = Vec::new();
    let mut i = 0;
    while i < coarse.len() {
        let mut j = i;
        while j + 1 < coarse.len() && coarse[j + 1] == coarse[i] {
            j += 1;
        }
        let c = coarse[i];
        let part = &sc[i..=j];
        let fine = (c - FINE_RADIUS..=c + FINE_RADIUS).max_by(|&x, &y| seg_score(&pre, part, x).total_cmp(&seg_score(&pre, part, y)).then(y.abs().cmp(&x.abs()))).unwrap_or(c);
        segments.push((i, j, fine));
        i = j + 1;
    }
    // Volver a los índices del pedido: cada tramo de líneas ordenadas → rangos de índices
    // originales. Si el pedido ya venía ordenado (lo normal) es el mismo rango.
    let mut per_cue = vec![0f64; cues.len()];
    for &(a, b, d) in &segments {
        for k in a..=b {
            per_cue[order[k]] = d as f64 * FRAME_S;
        }
    }
    let mut out: Vec<Segment> = Vec::new();
    for (k, &off) in per_cue.iter().enumerate() {
        match out.last_mut() {
            Some(s) if s.offset_s == off && s.last + 1 == k => s.last = k,
            _ => out.push(Segment { first: k, last: k, offset_s: off }),
        }
    }
    let confident = score >= MIN_SCORE && score >= null_score.max(0.0) * MIN_GAIN && score > base_score;
    Alignment { ratio, segments: out, score, null_score, base_score, known_s, confident }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Una "película" de voz sintética: bloques de habla de duraciones variadas con silencios.
    fn synthetic(duration: f64, seed: u64) -> (SpeechMap, Vec<(f64, f64)>) {
        let mut s = seed;
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % 10_000) as f64 / 10_000.0
        };
        let mut m = SpeechMap::new(duration);
        m.frames.fill(10);
        let mut cues = Vec::new();
        let mut t = 5.0;
        while t < duration - 10.0 {
            let len = 0.8 + rnd() * 3.5;
            cues.push((t, t + len));
            let a = (t / FRAME_S) as usize;
            let b = ((t + len) / FRAME_S) as usize;
            m.frames[a..b].fill(230);
            t += len + 0.3 + rnd() * rnd() * 25.0;
        }
        (m, cues)
    }

    #[test]
    fn constant_offset() {
        let (m, cues) = synthetic(1800.0, 7);
        let shifted: Vec<_> = cues.iter().map(|&(a, b)| (a - 3.7, b - 3.7)).collect();
        let al = align(&m, &shifted);
        assert!(al.confident, "{al:?}");
        assert_eq!(al.ratio, 1.0);
        assert_eq!(al.segments.len(), 1, "{:?}", al.segments);
        assert!((al.segments[0].offset_s - 3.7).abs() < 0.05, "{:?}", al.segments);
    }

    #[test]
    fn framerate() {
        let (m, cues) = synthetic(2400.0, 11);
        let r = RATIOS[1];
        let sub: Vec<_> = cues.iter().map(|&(a, b)| (a / r - 1.0, b / r - 1.0)).collect();
        let al = align(&m, &sub);
        assert!(al.confident);
        assert!((al.ratio - r).abs() < 1e-9, "{al:?}");
        for (i, c) in sub.iter().enumerate() {
            assert!((c.0 * al.ratio + al.offset_of(i) - cues[i].0).abs() < 0.1);
        }
    }

    /// Versión de cine sobre la extendida: a la referencia se le agregan dos escenas que el
    /// subtítulo no tiene (todo lo de después va corrido).
    #[test]
    fn inserted_scenes() {
        let (m, cues) = synthetic(3600.0, 3);
        let ins = |t: f64| if t > 2400.0 { 240.0 } else if t > 1000.0 { 95.0 } else { 0.0 };
        let sub: Vec<_> = cues.iter().filter(|c| !(1000.0..1095.0).contains(&c.0) && !(2495.0..2640.0).contains(&c.0)).map(|&(a, b)| (a - ins(a), b - ins(a))).collect();
        let al = align(&m, &sub);
        assert!(al.confident);
        assert_eq!(al.ratio, 1.0);
        let good = sub.iter().enumerate().filter(|(i, c)| (c.0 + al.offset_of(*i) - (c.0 + ins(c.0 + al.offset_of(*i)))).abs() < 0.1).count();
        assert!(good as f64 >= sub.len() as f64 * 0.98, "{good}/{} {:?}", sub.len(), al.segments);
    }

    /// Un subtítulo sin relación (otra película) no tiene que dar confianza.
    #[test]
    fn unrelated_is_not_confident() {
        let (m, _) = synthetic(3000.0, 5);
        let (_, other) = synthetic(3000.0, 99);
        let al = align(&m, &other);
        assert!(!al.confident, "{al:?}");
    }

    /// Con poca referencia (los primeros minutos) no se decide nada raro.
    #[test]
    fn partial_reference() {
        let (mut m, cues) = synthetic(3000.0, 21);
        let keep = (400.0 / FRAME_S) as usize;
        m.frames[keep..].fill(UNKNOWN);
        let shifted: Vec<_> = cues.iter().map(|&(a, b)| (a + 2.0, b + 2.0)).collect();
        let al = align(&m, &shifted);
        if al.confident {
            for (i, c) in shifted.iter().enumerate().filter(|(_, c)| c.0 < 380.0) {
                assert!((c.0 + al.offset_of(i) - cues[i].0).abs() < 0.1, "{:?}", al.segments);
            }
        }
    }

    #[test]
    fn from_cues_marks_known_span() {
        let m = SpeechMap::from_cues(100.0, &[(10.0, 12.0), (20.0, 21.0)]);
        assert!(!m.known_at(5.0));
        assert!(m.known_at(15.0));
        assert_eq!(m.frames[(11.0 / FRAME_S) as usize], 250);
        assert_eq!(m.frames[(15.0 / FRAME_S) as usize], 0);
    }
}
