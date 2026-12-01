// Sincronizacion automatica de los subtitulos de OpenSubtitles (server: media/src/speech.rs y
// subsync.rs; docs/API.md, "Subtitle sync"). El server devuelve una velocidad y tramos de lineas
// con su desfase; aca se aplican a las lineas y se recuerdan por archivo y pista ("hash:archivo|e:123"),
// solo en este dispositivo (como el retraso a mano, lib/subdelay.ts, que se suma encima).
import { read, write } from "./store";
import type { SubSync } from "./types";
import type { Cue } from "./vtt";

const KEY = "mythos.subSync";
const MAX = 200;

/** `r`: velocidad; `s`: [primera linea del tramo, desfase en s]; `score`: que tan bien encaja. */
export type Fit = { r: number; s: [number, number][]; score: number };

export function loadFits(): Record<string, Fit> {
  try {
    const raw = JSON.parse(read(KEY) ?? "{}");
    const out: Record<string, Fit> = {};
    if (raw && typeof raw === "object")
      for (const [k, v] of Object.entries(raw as Record<string, Fit>))
        if (v && typeof v.r === "number" && Array.isArray(v.s)) out[k] = v;
    return out;
  } catch {
    return {};
  }
}

/** Guarda el mapa (pasado el tope se olvidan los mas viejos: las claves quedan en orden de alta). */
export function saveFits(map: Record<string, Fit>) {
  const keys = Object.keys(map);
  for (const k of keys.slice(0, Math.max(0, keys.length - MAX))) delete map[k];
  write(KEY, JSON.stringify(map));
}

export function fitOf(r: SubSync): Fit {
  return { r: r.ratio, s: r.segments.map((x) => [x.first, Math.round(x.offset_s * 1000) / 1000]), score: r.score };
}

/** Las lineas con la velocidad y el desfase de cada tramo, ordenadas de nuevo por inicio. */
export function applyFit(raw: Cue[], fit: Fit | undefined): Cue[] {
  if (!fit || !fit.s.length) return raw;
  const out: Cue[] = [];
  let seg = 0;
  for (let i = 0; i < raw.length; i++) {
    while (seg + 1 < fit.s.length && fit.s[seg + 1][0] <= i) seg++;
    const d = fit.s[seg][1];
    const c = raw[i];
    out.push({ start: c.start * fit.r + d, end: c.end * fit.r + d, text: c.text });
  }
  return out.sort((a, b) => a.start - b.start);
}

/** Cuanto se corrieron las lineas en `t` (segundos del video), para avisar: con otra velocidad no
 *  es el desfase del tramo (a 25 → 23,976 fps, en el minuto 9 ya son ~20 s). */
export function offsetAt(raw: Cue[], fit: Fit, t: number): number {
  let d = fit.s[0]?.[1] ?? 0;
  for (const [first, x] of fit.s) {
    const c = raw[first];
    if (c && c.start * fit.r + x <= t) d = x;
  }
  return t - (t - d) / fit.r;
}

/** ¿Cambia algo que se note? Distinta velocidad, o alguna linea que se mueve mas de 0,15 s. */
export function differs(raw: Cue[], a: Fit | undefined, b: Fit): boolean {
  if (!a) return b.r !== 1 || b.s.some(([, d]) => Math.abs(d) > 0.15);
  if (a.r !== b.r) return true;
  const off = (f: Fit, i: number) => {
    let d = f.s[0]?.[1] ?? 0;
    for (const [first, x] of f.s) if (first <= i) d = x;
    return d;
  };
  for (let i = 0; i < raw.length; i += Math.max(1, Math.floor(raw.length / 400))) if (Math.abs(off(a, i) - off(b, i)) > 0.15) return true;
  return false;
}

// La version de OpenSubtitles que mejor encajo con cada archivo e idioma ("hash:archivo|spa" → id),
// para que la proxima vez se ponga esa directamente.
const BEST_KEY = "mythos.subBest";

export function loadBest(): Record<string, string> {
  try {
    const raw = JSON.parse(read(BEST_KEY) ?? "{}");
    return raw && typeof raw === "object" ? (raw as Record<string, string>) : {};
  } catch {
    return {};
  }
}

export function saveBest(map: Record<string, string>) {
  const keys = Object.keys(map);
  for (const k of keys.slice(0, Math.max(0, keys.length - MAX))) delete map[k];
  write(BEST_KEY, JSON.stringify(map));
}
