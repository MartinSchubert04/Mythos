<script lang="ts">
  // Lista de streams: calidad, tamaño, seeders (con color segun cuantos), fuente, tags como chips,
  // idiomas. Los que estan en cache (instantaneos) van destacados. Con `linkFor`, un menu chico
  // (⋯ al pasar el mouse, clic derecho o mantener apretado) para copiar el link directo o abrirlo
  // en VLC (desktop). En TV no hay menu: copiar un link o abrir VLC no tiene sentido ahi.
  // Si el server lo recomienda por lo que aprendio del usuario (`reasons`, server/src/taste.rs),
  // una linea dice por que ("Same group as last time · Spanish subs").
  // Se dibujan los primeros `PAGE` (vienen ordenados del mejor al peor) y "Mostrar N mas" agrega
  // de a `MORE`: una pelicula popular trae cientos (The Matrix: 433) y dibujarlos todos congelaba
  // la tele ~9 s al abrir el panel (medido en la PC con la CPU 6× mas lenta, docs/tizen.md).
  // En TV el nombre entero, en varias lineas y con espacios en vez de puntos: cortado no se leia
  // si era la extendida o un BluRay.
  import { Check, ChevronDown, Copy, Ellipsis, ExternalLink, HardDrive, Users, Zap } from "@lucide/svelte";
  import { tick } from "svelte";
  import { errText } from "../lib/api";
  import { canVlc, copyText, openInVlc } from "../lib/external";
  import { bytes, seedTone } from "../lib/format";
  import { i18n, t } from "../lib/i18n.svelte";
  import { press } from "../lib/press";
  import { langName } from "../lib/prefs.svelte";
  import { toast } from "../lib/toast.svelte";
  import { tv } from "../lib/tv.svelte";
  import type { Stream } from "../lib/types";
  import PopMenu, { type PopItem } from "./PopMenu.svelte";

  let {
    streams,
    current = "",
    onpick,
    onmedia = false,
    linkFor,
  }: {
    streams: Stream[];
    current?: string;
    onpick: (s: Stream) => void;
    onmedia?: boolean;
    /** El link directo (con el token) de un stream: prende el menu de cada uno. */
    linkFor?: (s: Stream) => Promise<string>;
  } = $props();

  const PAGE = 30;
  const MORE = 50;
  let shown = $state(PAGE);
  let listEl = $state<HTMLDivElement>();
  // Otra lista (otro titulo o episodio): de nuevo desde los primeros.
  $effect.pre(() => {
    void streams;
    shown = PAGE;
  });
  // El que se esta viendo siempre a la vista, aunque este mas abajo.
  const limit = $derived(Math.max(shown, streams.findIndex((s) => s.key === current) + 1));
  const visible = $derived(streams.slice(0, limit));
  async function showMore() {
    const from = limit;
    shown = limit + MORE;
    // Con el teclado o el control, el foco pasa al primero de los nuevos (el boton se fue abajo).
    await tick();
    if (listEl?.contains(document.activeElement)) listEl.querySelectorAll<HTMLElement>(".item > .stream")[from]?.focus();
  }

  /** "The.Lord.of.the.Rings.2002.Extended.2160p" → con espacios. Quedan los puntos de los canales
   *  y versiones cortas ("5.1", "AAC2.0"): un digito antes y uno despues. */
  const digit = (c: string | undefined) => !!c && c >= "0" && c <= "9";
  const keepDot = (str: string, i: number) => digit(str[i - 1]) && !digit(str[i - 2]) && digit(str[i + 1]) && !digit(str[i + 2]);
  const spaced = (title: string) =>
    title
      .replace(/[._]/g, (m, i: number, str: string) => (m === "." && keepDot(str, i) ? m : " "))
      .replace(/\s{2,}/g, " ")
      .trim();
  const EDITIONS = new Set(["EXTENDED", "DIRECTOR'S CUT", "UNRATED", "THEATRICAL", "IMAX", "REMASTERED"]);

  let menu = $state<{ s: Stream; x: number; y: number } | null>(null);
  const withMenu = $derived(!!linkFor && !tv.on);
  const items = (s: Stream): PopItem[] => [
    ...(canVlc
      ? [
          {
            label: t("browse.streams.vlc"),
            icon: ExternalLink,
            title: t("browse.streams.warn"),
            run: async () => {
              try {
                await openInVlc(await linkFor!(s));
              } catch (e) {
                toast(String(e).includes("VLC") ? String(e) : t("browse.streams.vlcFailed", { e: errText(e) }), true);
              }
            },
          },
        ]
      : []),
    {
      label: t("browse.streams.copy"),
      icon: Copy,
      title: t("browse.streams.warn"),
      run: async () => {
        try {
          await copyText(await linkFor!(s));
          toast(t("browse.streams.copied"));
        } catch (e) {
          toast(errText(e), true);
        }
      },
    },
  ];

  function openAt(s: Stream, x: number, y: number) {
    menu = { s, x, y };
  }
  function fromButton(e: MouseEvent, s: Stream) {
    e.stopPropagation();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    if (menu?.s.key === s.key) menu = null;
    else openAt(s, r.right - 200, r.bottom + 4);
  }

  /** Los motivos del server en palabras. */
  /** En medio de una frase en español el idioma va en minúscula ("Subtítulos en español"). */
  function subLangName(code: string): string {
    const n = langName(code);
    return i18n.lang === "es" ? n.toLocaleLowerCase("es") : n;
  }
  function why(rs: string[] | undefined): string {
    return (rs ?? [])
      .map((r) =>
        r === "same_group"
          ? t("browse.streams.why.sameGroup")
          : r === "liked_group"
            ? t("browse.streams.why.likedGroup")
            : r === "dual_audio"
              ? t("browse.streams.why.dualAudio")
              : r.startsWith("subs:")
                ? t("browse.streams.why.subs", { lang: subLangName(r.slice(5)) })
                : "",
      )
      .filter(Boolean)
      .join(" · ");
  }

  const qClass = (q: string) => (q === "2160p" ? "uhd" : q === "1080p" ? "fhd" : q === "720p" ? "hd" : "sd");
</script>

<div class="list" class:onmedia bind:this={listEl}>
  {#each visible as s, i (s.key)}
    <div class="item">
      <button
        class="stream"
        class:cached={s.cached}
        class:on={s.key === current}
        class:has-more={withMenu}
        style="--i: {i}"
        onclick={() => onpick(s)}
        use:press={withMenu ? (x, y) => openAt(s, x, y) : undefined}
      >
        <span class="q {qClass(s.quality)}">{s.quality === "unknown" ? "?" : s.quality.replace("p", "")}<small>{s.quality.endsWith("p") ? "p" : ""}</small></span>
        <span class="main">
          {#if tv.on}<span class="title wrap">{spaced(s.title)}</span>{:else}<span class="title ellipsis" title={s.title}>{s.title}</span>{/if}
          <span class="facts">
            {#if s.cached}<span class="chip ok instant"><Zap size={11} fill="currentColor" />{t("browse.streams.instant")}</span>{/if}
            {#if s.size_bytes}<span class="fact"><HardDrive size={12} />{bytes(s.size_bytes)}</span>{/if}
            {#if s.seeders != null}<span class="fact seed {seedTone(s.seeders)}"><Users size={12} />{s.seeders}</span>{/if}
            {#if s.source}<span class="fact src">{s.source}</span>{/if}
            {#if s.languages.length}<span class="fact langs">{s.languages.join(" ")}</span>{/if}
          </span>
          {#if why(s.reasons)}<span class="why">{why(s.reasons)}</span>{/if}
          {#if s.tags.length}
            <span class="tags">
              {#each s.tags as tag (tag)}<span class="chip" class:edition={EDITIONS.has(tag)} class:accent={tag === "HDR" || tag === "DV" || tag === "REMUX"}>{tag}</span>{/each}
            </span>
          {/if}
        </span>
        {#if s.key === current}<span class="cur"><Check size={16} /></span>{:else if i === 0}<span class="best">{t("browse.streams.best")}</span>{/if}
      </button>
      {#if withMenu}
        <button class="more" class:open={menu?.s.key === s.key} title={t("browse.streams.more")} aria-label={t("browse.streams.moreOptions")} aria-haspopup="menu" onclick={(e) => fromButton(e, s)}>
          <Ellipsis size={16} />
        </button>
      {/if}
    </div>
  {:else}
    <div class="none">
      <b>{t("browse.streams.none")}</b>
      <span>{t("browse.streams.noneHint")}</span>
    </div>
  {/each}
  {#if streams.length > limit}
    <button class="btn more-btn" onclick={showMore}>
      <ChevronDown size={16} />{t("browse.streams.showMore", { n: Math.min(MORE, streams.length - limit), left: streams.length - limit })}
    </button>
  {/if}
</div>

{#if menu}
  <PopMenu x={menu.x} y={menu.y} items={items(menu.s)} {onmedia} label={t("browse.streams.options")} onclose={() => (menu = null)} />
{/if}

<style>
  .item {
    position: relative;
  }
  .item > .stream {
    width: 100%;
  }
  /* El ⋯ aparece al pasar el mouse, arriba a la derecha (no tapa "Best" ni el tilde). */
  .more {
    position: absolute;
    top: 4px;
    right: 4px;
    display: grid;
    place-items: center;
    width: 28px;
    height: 24px;
    border-radius: var(--radius-sm);
    color: var(--text-2);
    background: var(--panel-2);
    border: var(--border) solid var(--line);
    opacity: 0;
    transition:
      opacity 0.15s,
      background 0.15s;
  }
  .item:hover .more,
  .more:focus-visible,
  .more.open {
    opacity: 1;
  }
  .more:hover {
    color: var(--text);
    background: var(--hover);
  }
  /* En pantallas tactiles se mantiene apretado el stream: sin boton extra. */
  @media (hover: none) {
    .more {
      display: none;
    }
    .stream.has-more {
      -webkit-touch-callout: none;
    }
  }
  .onmedia .more {
    color: var(--on-media-2);
    background: var(--media-scrim);
    border-color: var(--media-line);
  }
  .onmedia .more:hover {
    color: var(--on-media);
    background: var(--media-line);
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .stream {
    display: flex;
    align-items: center;
    gap: 13px;
    padding: 11px 13px;
    text-align: left;
    border-radius: var(--radius);
    background: var(--panel);
    border: var(--border) solid var(--line);
    animation: rise 0.3s cubic-bezier(0.2, 0.8, 0.2, 1) backwards;
    animation-delay: calc(min(var(--i), 14) * 28ms);
    transition:
      border-color 0.15s,
      background 0.15s,
      transform 0.18s cubic-bezier(0.2, 0.8, 0.2, 1);
  }
  /* Equipos flojos y tele (lib/perf.ts): sin la entrada escalonada (cada fila una animacion). */
  :global([data-lite]) .stream {
    animation: none;
  }
  .stream:hover {
    border-color: var(--line-strong);
    background: var(--panel-2);
    transform: translateX(3px);
  }
  .stream:active {
    transform: scale(0.99);
  }
  .stream.cached {
    border-color: color-mix(in srgb, var(--ok) 45%, var(--line));
    background: color-mix(in srgb, var(--ok) 6%, var(--panel));
  }
  .stream.on {
    border-color: var(--accent);
    box-shadow: 0 0 0 1px var(--accent);
  }
  .q {
    flex: none;
    width: 52px;
    height: 40px;
    display: grid;
    place-items: center;
    grid-auto-flow: column;
    justify-content: center;
    align-items: baseline;
    padding-top: 9px;
    border-radius: var(--radius-sm);
    font-weight: 780;
    font-size: 15px;
    font-variant-numeric: tabular-nums;
    background: var(--panel-2);
    color: var(--text-2);
    border: var(--border) solid var(--line);
  }
  .q small {
    font-size: 10px;
    font-weight: 600;
    margin-left: 1px;
  }
  .q.uhd {
    color: var(--accent-ink);
    background: var(--primary-bg);
    border-color: transparent;
  }
  .q.fhd {
    color: var(--accent);
    border-color: color-mix(in srgb, var(--accent) 50%, transparent);
  }
  .main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .title {
    font-weight: 560;
    font-size: 13px;
    color: var(--text);
  }
  .facts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 12px;
    font-size: 12px;
    color: var(--text-2);
  }
  .fact {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .seed.ok {
    color: var(--ok);
  }
  .seed.warn {
    color: var(--warn);
  }
  .seed.bad {
    color: var(--danger);
  }
  .src {
    color: var(--text-3);
  }
  .tags {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .tags .chip {
    height: 18px;
    font-size: 10.5px;
  }
  /* La edicion (extendida, del director...) se distingue de lejos. */
  .tags .chip.edition {
    color: var(--accent-ink);
    background: var(--primary-bg);
    border-color: transparent;
    font-weight: 700;
  }
  /* TV: el nombre entero (hasta 3 lineas). */
  .title.wrap {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    overflow: hidden;
    overflow-wrap: anywhere;
    line-height: 1.3;
  }
  .more-btn {
    align-self: center;
    margin-top: 4px;
  }
  .instant {
    height: 18px;
    font-size: 10.5px;
    border-color: color-mix(in srgb, var(--ok) 45%, transparent);
  }
  .why {
    font-size: 12px;
    font-weight: 600;
    color: var(--accent);
  }
  .cur {
    color: var(--accent);
    display: grid;
  }
  .best {
    flex: none;
    font-size: 10.5px;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--accent);
  }
  .none {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 30px 10px;
    text-align: center;
    color: var(--text-2);
    line-height: 1.5;
  }
  .none b {
    color: var(--text);
  }
  /* Encima del video: vidrio oscuro. */
  .onmedia .stream {
    background: color-mix(in srgb, var(--media-scrim) 70%, transparent);
    border-color: var(--media-line);
    color: var(--on-media);
  }
  .onmedia .stream:hover {
    background: color-mix(in srgb, var(--on-media) 10%, var(--media-scrim));
  }
  .onmedia .title {
    color: var(--on-media);
  }
  .onmedia .facts,
  .onmedia .src {
    color: var(--on-media-2);
  }
  .onmedia .q {
    background: var(--media-line);
    border-color: transparent;
    color: var(--on-media);
  }
  .onmedia .q.uhd {
    background: var(--primary-bg);
    color: var(--accent-ink);
  }
</style>
